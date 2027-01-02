use super::*;

impl CoreRuntime {
    pub fn open(
        options: RuntimeOptions,
        analytics: Arc<crate::analytics::AnalyticsStore>,
        home_lock: crate::repository::HomeLock,
    ) -> Result<Self, RuntimeError> {
        options.validate()?;
        let model_catalogs = model_selection::ModelCatalogs::open(&options.home_directory)?;
        let (repository, persisted) =
            crate::repository::Repository::open_with_lock(&options.home_directory, home_lock)?;
        if let Err(error) = runtime_environment_auth::recover_deleted_environment_credentials(
            &options.home_directory,
            &persisted.agent_runtimes,
        ) {
            tracing::warn!(target: "velune_application", event = "runtime_environment_credential_cleanup_failed", detail = %error);
        }
        let runtime_workspaces = runtime_workspaces::RuntimeWorkspaces::open(
            &options.home_directory,
            &persisted.agent_runtimes,
        )?;
        let workspaces = workspaces::Workspaces::open(&options.home_directory);
        let conversation_links = repository.load_conversation_links()?;
        let composer_choices = repository.load_composer_choices()?;
        let turn_requests = repository.load_turn_requests()?;
        let runtime_instances = persisted
            .agent_harnesses
            .iter()
            .map(|harness| {
                crate::runtime_catalog::project_instance(&persisted.agent_runtimes, harness)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let organization = repository.load_conversation_organization()?;
        let projects = project_library::open_local_projects(
            &options.home_directory,
            &organization,
            &runtime_instances,
            &conversation_links,
        )?;
        let project_locations = project_library::SessionLocations::open(&options.home_directory)?;
        let (resource_templates, resource_bindings) = repository.load_resource_library()?;
        let assembly_rules = repository.load_assembly_rules()?;
        let assembly_overrides = repository.load_assembly_overrides()?;
        let handoffs = handoff::Handoffs::open(&options.home_directory);
        let detached_turns = detached_turns::Registry::open(&options.home_directory);
        let handoff_forks = handoff_summary::ForkRegistry::open(&options.home_directory);
        let data_changes = crate::data_changes::DataChanges::default();
        let mut scheduled_tasks = crate::scheduled_tasks::Store::open(&options.home_directory)?;
        scheduled_tasks.changes = data_changes.clone();
        let scheduling_state = velune_gateway::SchedulingState::default();
        let billing = Arc::new(crate::billing::Billing::new(data_changes.clone()));
        billing.configure(&persisted.gateways);
        let subscription_quota = crate::subscription_quota::SubscriptionQuota::new(
            options.home_directory.clone(),
            &persisted.gateways,
            scheduling_state.clone(),
        );
        let provider_account = crate::provider_account::ProviderAccountService::new(
            options.home_directory.clone(),
            &persisted.gateways,
        );
        subscription_quota.set_data_changes(data_changes.clone());
        provider_account.set_data_changes(data_changes.clone());
        let execution_backends = velune_gateway::ExecutionBackends::with_claude_cache_directory(
            options.home_directory.join("claude-bridge-cache"),
        );
        let runtime_quota = Arc::new(crate::runtime_quota::RuntimeQuota::new(
            data_changes.clone(),
        ));
        let worktree_origins = worktree_origins::WorktreeOrigins::load(&options.home_directory);
        Ok(Self {
            data_changes,
            background_observations: Default::default(),
            agent_observations: Default::default(),
            submission_cancellation: None,
            telemetry: None,
            native_user_messages: None,
            options,
            collaboration: Default::default(),
            mcp_recorder: None,
            session: Default::default(),
            parked: Vec::new(),
            observed_conversations: BTreeSet::new(),
            control_observations: control::ControlObservations::new()
                .map_err(|error| RuntimeError::context("控制权观察服务无法启动", error))?,
            handoff_forks,
            execution_workers: execution_workers::ExecutionWorkers::start()?,
            execution_command: None,
            execution_results: BTreeMap::new(),
            continuation_replies: BTreeMap::new(),
            edited_fork_replies: BTreeMap::new(),
            cohub_created_identities: Vec::new(),
            detached_turns,
            restart_shutdown: None,
            restart_recovery: Default::default(),
            handoff_compaction_events: Vec::new(),
            prepared_handoff_work_id: None,
            elsewhere: live::ElsewhereScan::default(),
            codex_lists: live::CodexListWatch::default(),
            finished_turns: session::FinishedTurns::default(),
            scheduled_tasks,
            schedule_next_check: Some(std::time::Instant::now()),
            scheduled_runs_pending: false,
            owner_wakers: BTreeMap::new(),
            scheduled_history: None,
            handoffs,
            repository,
            gateways: persisted.gateways,
            model_templates: persisted.model_templates,
            conversation_links,
            history_source_generations: BTreeMap::new(),
            pending_history_reads: BTreeMap::new(),
            conversation_browser_limits: crate::ConversationBrowserLimits {
                page: persisted.conversation_browser_group_limit,
                total: persisted.conversation_browser_total_limit,
            },
            organization,
            projects,
            project_host_id: None,
            project_locations: project_locations.into(),
            marks_index: Default::default(),
            projection_cache: Default::default(),
            native_projects_revision: Default::default(),
            attachment_cleanup: Default::default(),
            queued_attachment_work: Vec::new(),
            observed_file_origins: Default::default(),
            async_question_marks_retry_at: None,
            browser_window: Default::default(),
            read_group_retention: Default::default(),
            client_baseline: None,
            device_usage_display_in_view: None,
            local_presentation_commit: std::cell::RefCell::new(None),
            unread_holds: Default::default(),
            last_listed: Default::default(),
            installed_entries: Default::default(),
            archived_listing: Default::default(),
            archive_refresh_required: Default::default(),
            view_read_generation: 0,
            native_read_generation: 0,
            history_failures: Default::default(),
            executable_health: Default::default(),
            reached: Default::default(),
            outline_presentation: persisted.outline_presentation,
            linked_conversation_opening: persisted.linked_conversation_opening,
            usage_display: persisted.usage_display,
            context_usage_display: persisted.context_usage_display,
            status_line: crate::config::canonical_status_line(persisted.status_line),
            composer_choices,
            archive_generations: BTreeMap::new(),
            pending_unarchives: BTreeMap::new(),
            turn_requests,
            pending_turn_requests: None,
            edit_read: None,
            resource_templates,
            resource_observations: std::cell::RefCell::new(
                resource_library::ResourceObservations::new()?,
            ),
            resource_sync_due: resource_bindings
                .iter()
                .map(|binding| binding.runtime_id.clone())
                .collect(),
            resource_bindings,
            assembly_rules,
            assembly_overrides,
            conversation_browser_preferences: {
                #[allow(unused_mut)] // only test builds adjust it
                let mut preferences = persisted.conversation_browser_preferences;
                // Layout and paging tests build fixtures without origin evidence;
                // tests of the origin filter set it explicitly.
                #[cfg(test)]
                if preferences.initiator.is_none() {
                    preferences.initiator = Some(crate::config::ConversationInitiatorFilter::All);
                }
                preferences
            },
            subscription_login: None,
            authentication_provider: None,
            runtime_instances,
            agent_runtimes: persisted.agent_runtimes,
            workspace_target_generations: persisted.workspace_target_generations,
            runtime_workspaces,
            workspaces,
            environment_health: Default::default(),
            stopping_environments: Default::default(),
            environment_probe_generation: Default::default(),
            executable_config_generations: BTreeMap::new(),
            executable_config_generation: 0,
            cage_startups: Default::default(),
            agent_harnesses: persisted.agent_harnesses,
            next_turn_runtime_id: None,
            authentication: None,
            pending_runtime_auth: BTreeMap::new(),
            model_catalogs: std::cell::RefCell::new(model_catalogs),
            acp_capability_cache: Default::default(),
            acp_list_backoff: Default::default(),
            native_projects: Default::default(),
            history_listings: Default::default(),
            history_index_generation: Default::default(),
            codex_active_indexes: Default::default(),
            delivery: delivery::TranscriptDelivery::new(),
            prepared_remote_resources: Default::default(),
            observed_remote_resources: Default::default(),
            remote_homes: Default::default(),
            sub_agent_failures: Default::default(),
            worktree_origins: worktree_origins.into(),
            turn_failures: Default::default(),
            failure_notices: Default::default(),
            pi_binding_aliases: Default::default(),
            analytics,
            scheduling_state,
            execution_backends,
            retired_gateway_providers: Vec::new(),
            pending_provider_identity_changes: Default::default(),
            provider_account,
            subscription_quota,
            billing,
            runtime_quota,
        })
    }
}
