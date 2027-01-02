use super::*;
use crate::RuntimeExecution;
mod preferences;

#[derive(PartialEq)]
struct InstalledSourceBasis {
    generation: u64,
    sources: Vec<runtime_source::RuntimeSourceKey>,
    active: Vec<ConversationSummary>,
    links: Vec<crate::config::ConversationLink>,
}

pub(super) struct InstalledEntries {
    basis: InstalledSourceBasis,
    entries: organization::ListedEntries,
}

fn empty_default_gateway() -> GatewayConfig {
    GatewayConfig {
        id: "default".into(),
        name: "默认网关".into(),
        providers: Vec::new(),
        routes: Vec::new(),
    }
}

impl CoreRuntime {
    fn refresh_list_sources(&self, archive_only: bool) -> Vec<organization::ListedSource> {
        let marked = archive_only.then(|| self.archived_conversation_ids().collect());
        let segments = self.link_segment_ids(marked.as_ref());
        let active_runtimes = marked.as_ref().map(|ids| {
            ids.iter()
                .chain(&segments)
                .filter_map(|id| id.split_once(':').map(|(runtime_id, _)| runtime_id))
                .collect::<std::collections::BTreeSet<_>>()
        });
        for runtime in &self.runtime_instances {
            if !self.runtime_availability_for(runtime).execution_enabled
                || self.cage_history_blocked(&runtime.id)
                || active_runtimes
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(runtime.id.as_str()))
            {
                continue;
            }
            let _ = self.index_history(runtime);
        }
        self.read_link_segments(&segments);
        *self.archived_listing.borrow_mut() = if self.shows_archived() {
            self.natively_archived()
        } else {
            BTreeMap::new()
        };
        self.archive_refresh_required.set(false);
        self.cached_sources()
    }

    pub(super) fn cached_sources(&self) -> Vec<organization::ListedSource> {
        if self.shows_archived() && self.archive_refresh_required.replace(false) {
            *self.archived_listing.borrow_mut() = self.natively_archived();
        }
        self.cached_sources_with_archives(&self.archived_listing.borrow())
    }

    pub(super) fn cached_sources_with_archives(
        &self,
        archived: &BTreeMap<String, browsing::HistoryArchive>,
    ) -> Vec<organization::ListedSource> {
        self.collect_sources(archived, &self.active_list_summaries(), None)
    }

    fn active_list_summaries(&self) -> Vec<ConversationSummary> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .filter(|session| {
                (session.active_state.live().is_some() || session.pending_native_fork.is_some())
                    && session.side.is_none()
            })
            .filter_map(|session| session.projected().map(|view| view.conversation.clone()))
            .collect()
    }

    /// Reuse the ordered sources of the current index. Archives belong to the
    /// current client view and are assembled with its own native archive reads.
    pub(super) fn installed_active_entries(&self) -> organization::ListedEntries {
        let basis = InstalledSourceBasis {
            generation: self.list_index_generation(),
            sources: self
                .runtime_instances
                .iter()
                .filter(|runtime| self.runtime_availability_for(runtime).execution_enabled)
                .filter_map(|runtime| self.runtime_source_key(runtime).ok())
                .collect(),
            active: self.active_list_summaries(),
            links: self.conversation_links.clone(),
        };
        let mut cached = self.installed_entries.borrow_mut();
        if let Some(cached) = &*cached
            && cached.basis == basis
        {
            return cached.entries.clone();
        }
        let entries = organization::ListedEntries::new(self.collect_sources(
            &BTreeMap::new(),
            &basis.active,
            None,
        ));
        *cached = Some(InstalledEntries {
            basis,
            entries: entries.clone(),
        });
        entries
    }

    pub(super) fn installed_browse_entries(&self) -> organization::ListedEntries {
        if !self.shows_archived() {
            return self.installed_active_entries();
        }
        let marked = self.conversation_links.is_empty().then(|| {
            self.archived_conversation_ids()
                .collect::<std::collections::HashSet<_>>()
        });
        organization::ListedEntries::new(self.collect_sources(
            &self.archived_listing.borrow(),
            &self.active_list_summaries(),
            marked.as_ref(),
        ))
    }

    fn collect_sources(
        &self,
        archived: &BTreeMap<String, browsing::HistoryArchive>,
        active: &[ConversationSummary],
        marked: Option<&std::collections::HashSet<&str>>,
    ) -> Vec<organization::ListedSource> {
        let mut conversations = Vec::new();
        let mut provisional = std::collections::HashSet::new();
        for runtime in self.runtime_instances.iter().filter(|r| r.enabled) {
            let Some(listing) = self.cached_history_listing(runtime) else {
                continue;
            };
            for entry in listing.selected_entries(marked) {
                // A cold row has no transcript yet; the folder it lives in still names its
                // directory, so it starts in its project and stays there once read.
                let cwd = entry.hint.cwd.clone().or_else(|| {
                    let folder = entry.hint.file_path.as_deref()?.parent()?.file_name()?;
                    self.cwd_from_encoded_folder(&runtime.id, folder.to_str()?)
                });
                match &entry.state {
                    browsing::EntryState::Read(summary) => {
                        match cwd.filter(|_| summary.cwd.is_none()) {
                            Some(cwd) => {
                                let mut located = summary.projected();
                                located.cwd = Some(cwd);
                                conversations.push(located.into());
                            }
                            None => conversations.push(summary.clone()),
                        }
                    }
                    browsing::EntryState::Unread => {
                        provisional.insert(entry.id.clone());
                        conversations.push(
                            ConversationSummary {
                                initiator: entry.hint.initiator,
                                native_read_state: None,
                                id: entry.id.clone(),
                                title: velune_conversation::ConversationTitle::Untitled,
                                updated_at_unix_ms: entry.hint.activity_unix_ms,
                                created_at_unix_ms: entry.hint.created_unix_ms,
                                runtime_id: runtime.id.clone(),
                                cwd,
                                native_activity: None,
                                content_version: None,
                                can_rename: false,
                                can_delete: false,
                                parent_conversation_id: entry.hint.parent_conversation_id.clone(),
                                fork_parent_id: entry.hint.fork_parent_id.clone(),
                            }
                            .into(),
                        );
                    }
                }
            }
        }
        for summary in active {
            match conversations.iter().position(|item| item.id == summary.id) {
                Some(position) => {
                    if let Some(created_at_unix_ms) = summary.created_at_unix_ms {
                        conversations[position] = conversations[position]
                            .clone()
                            .filling_created_at(created_at_unix_ms);
                    }
                }
                None => conversations.push(summary.clone().into()),
            }
        }
        let mut sources: Vec<_> = self
            .linked_summaries(conversations)
            .into_iter()
            .map(|summary| organization::ListedSource {
                provisional: provisional.contains(&summary.id),
                summary,
                archived_natively: false,
            })
            .collect();
        sources.extend(
            archived
                .values()
                .filter(|archive| archive.source.is_current(self))
                .flat_map(|archive| {
                    archive
                        .summaries
                        .iter()
                        .cloned()
                        .map(|summary| organization::ListedSource {
                            summary,
                            archived_natively: true,
                            provisional: false,
                        })
                }),
        );
        sources
    }

    pub(crate) fn list(&self) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
        let start = std::time::Instant::now();
        self.refresh_project_origins();
        let sources = self.refresh_list_sources(self.shows_archived());
        let indexed = std::time::Instant::now();
        self.reset_browser_allocation();
        let result = self.configuration_from_sources(sources, false);
        let finished = std::time::Instant::now();
        if (finished - start).as_millis() >= 100 {
            tracing::info!(target: "velune_application", event = "conversation_list", archived = self.shows_archived(),
                refresh_ms = (indexed - start).as_millis() as u64, build_page_ms = (finished - indexed).as_millis() as u64);
        }
        Ok(result)
    }

    /// The current view built from what the history worker has installed.
    pub(crate) fn list_refreshed(&self) -> crate::ConfigurationSnapshot {
        if !self.shows_archived() {
            self.archived_listing.borrow_mut().clear();
        }
        self.reset_browser_allocation();
        self.list_installed_window()
    }

    pub(crate) fn list_installed_window(&self) -> crate::ConfigurationSnapshot {
        let page = self.browse_entries(self.installed_browse_entries(), None, false, true);
        self.configuration_from_page(page)
    }

    pub(crate) fn cached_list(&self) -> crate::ConfigurationSnapshot {
        self.configuration_from_sources(self.cached_sources(), true)
    }

    pub(crate) fn indexed_conversation_directory(&self) -> crate::IndexedDirectory {
        use crate::{HistoryGap, IndexedDirectory};

        if self.shows_archived() {
            return IndexedDirectory::Unknown {
                gaps: vec![HistoryGap::ArchivedView],
            };
        }
        // An indexed update replaces the client's current page. Count the
        // same directory as the full list or unseen rows lose their paging
        // controls. The installed window already excludes provisional rows.
        let (has_complete_source, gaps) = self.indexed_directory_coverage();
        let snapshot = self.list_installed_window();
        if !gaps.is_empty() && !has_complete_source && snapshot.conversations.is_empty() {
            return IndexedDirectory::Unknown { gaps };
        }
        if gaps.is_empty() {
            IndexedDirectory::Complete { snapshot }
        } else {
            IndexedDirectory::Partial { snapshot, gaps }
        }
    }

    pub(super) fn list_after_live_rename(
        &self,
        id: &str,
        title: &str,
    ) -> crate::ConfigurationSnapshot {
        let mut page = self.browse_window(self.cached_sources(), None, false, false);
        if let Some(item) = page
            .conversations
            .iter_mut()
            .find(|item| item.conversation.id == id)
        {
            item.conversation.title = velune_conversation::conversation_title(Some(title), None);
        }
        self.configuration_from_page(page)
    }

    fn configuration_from_sources(
        &self,
        sources: Vec<organization::ListedSource>,
        extend_index: bool,
    ) -> crate::ConfigurationSnapshot {
        let page = self.browse_read(sources, None, extend_index);
        self.configuration_from_page(page)
    }

    fn configuration_from_page(&self, page: organization::Page) -> crate::ConfigurationSnapshot {
        let mut history_failures = self.history_failures.borrow().clone();
        history_failures.sort_by(|a, b| {
            (&a.runtime_id, a.stage, &a.conversation_id).cmp(&(
                &b.runtime_id,
                b.stage,
                &b.conversation_id,
            ))
        });
        let runtime_types = runtime_types();
        let provider_import_types = std::iter::once(provider_import::descriptor())
            .chain(
                runtime_types
                    .iter()
                    .filter(|kind| crate::native_provider_import::TYPES.contains(&kind.id))
                    .cloned(),
            )
            .collect();
        let protocol = |id: crate::config::Protocol, name: &str| crate::ProtocolDescriptor {
            id,
            name: name.into(),
            supported: true,
        };
        crate::ConfigurationSnapshot {
            conversations: page.conversations,
            conversation_groups: page.groups,
            conversation_projects: page.projects,
            working_directory_projects: page.working_directory_projects,
            shows_archived: self.shows_archived(),
            history_pending: self.browser_history_pending(),
            history_failures,
            list_failures: self.browser_window.failures.clone(),
            harness_executable_health: Some(self.executable_health_map()),
            gateways: self.public_gateways(),
            runtime_instances: self.public_runtime_instances(),
            runtime_types,
            model_templates: self.model_templates.clone(),
            conversation_browser_limits: self.conversation_browser_limits,
            outline_presentation: self.outline_presentation,
            linked_conversation_opening: self.linked_conversation_opening,
            usage_display: self.usage_display,
            device_usage_display: Some(
                self.device_usage_display_in_view
                    .unwrap_or(self.usage_display),
            ),
            context_usage_display: self.context_usage_display,
            conversation_browser_preferences: page.preferences,
            status_line: self.status_line.clone(),
            provider_import_types,
            protocols: vec![
                protocol(
                    crate::config::Protocol::ChatCompletions,
                    "OpenAI Chat Completions v1",
                ),
                protocol(crate::config::Protocol::Responses, "OpenAI Responses v1"),
                protocol(crate::config::Protocol::Messages, "Anthropic Messages"),
                protocol(crate::config::Protocol::Gemini, "Gemini GenerateContent"),
            ],
            selected_runtime_instance_id: self.next_turn_runtime_id.clone(),
            browser_runtime_ids: Some(page.runtime_ids),
            runtime_availability: self.runtime_availability_map(),
        }
    }

    pub(super) fn public_runtime_instances(&self) -> Vec<RuntimeInstance> {
        self.runtime_instances
            .iter()
            .map(published_runtime)
            .chain(self.cohub_agents())
            .collect()
    }

    pub(crate) fn preview_provider_import(
        &self,
        gateway_id: String,
        runtime_id: String,
    ) -> Result<crate::ProviderImportPreview, RuntimeError> {
        self.prepare_provider_preview(gateway_id, runtime_id)?()
    }

    pub(crate) fn prepare_provider_preview(
        &self,
        gateway_id: String,
        runtime_id: String,
    ) -> Result<
        impl FnOnce() -> Result<crate::ProviderImportPreview, RuntimeError> + Send + use<>,
        RuntimeError,
    > {
        let gateway = match self.gateways.iter().find(|item| item.id == gateway_id) {
            Some(gateway) => gateway.clone(),
            None if gateway_id == "default" => empty_default_gateway(),
            None => return Err(RuntimeError::not_found("网关", &gateway_id)),
        };
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .configured_instance()?;
        let runtime = self.checked_runtime(runtime)?.into_owned();
        let options = self.options.clone();
        Ok(move || provider_import::preview(&runtime, &gateway, &options))
    }

    pub(crate) fn mcp_provider_source(&self, id: &str) -> Option<(String, String, String)> {
        let runtime = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == id)?;
        let environment = self
            .agent_harnesses
            .iter()
            .find(|harness| harness.id == id)
            .and_then(runtime_environment::bound_runtime_id)?;
        Some((
            runtime.gateway_id.clone(),
            runtime.type_id.id().into(),
            environment.into(),
        ))
    }

    pub(crate) fn mcp_provider_sources(&self) -> Vec<String> {
        self.runtime_instances
            .iter()
            .filter(|runtime| {
                runtime.type_id == RuntimeKind::Pi
                    || crate::native_provider_import::TYPES.contains(&runtime.type_id)
            })
            .map(|runtime| runtime.id.clone())
            .collect()
    }

    pub(crate) fn apply_provider_import(
        &mut self,
        gateway_id: String,
        runtime_id: String,
        preview_token: String,
        selections: Vec<crate::ImportSelection>,
        replace_existing: bool,
    ) -> Result<crate::ImportResult, RuntimeError> {
        let gateway_id = gateway_id.as_str();
        let existing = self.gateways.iter().position(|item| item.id == gateway_id);
        if existing.is_none() && gateway_id != "default" {
            return Err(RuntimeError::not_found("网关", gateway_id));
        }
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance();
        let mut imported_gateway = existing
            .map(|index| self.gateways[index].clone())
            .unwrap_or_else(empty_default_gateway);
        let previous = imported_gateway.clone();
        let resolved = self.checked_runtime(runtime)?;
        let result = provider_import::apply(
            &resolved,
            &preview_token,
            &selections,
            replace_existing,
            &mut imported_gateway,
            &self.options,
            &self.runtime_instances,
        )?;
        if imported_gateway.providers.is_empty() {
            return Err(RuntimeError::invalid(
                "provider import selected no providers",
            ));
        }
        let gateway_changed = imported_gateway != previous;
        let previous_runtimes = self.runtime_instances.clone();
        if let Some(index) = existing {
            self.gateways[index] = imported_gateway;
        } else {
            self.gateways.push(imported_gateway);
        }
        if let Err(error) = self.persist() {
            self.runtime_instances = previous_runtimes;
            if let Some(index) = existing {
                self.gateways[index] = previous;
            } else {
                self.gateways.pop();
            }
            return Err(error);
        }
        self.sync_scheduling(std::slice::from_ref(&previous));
        let execution_invalidated =
            gateway_changed && self.invalidate_gateway_execution(gateway_id)?;
        Ok(crate::ImportResult {
            imported_provider_ids: result.imported,
            skipped_provider_ids: result.skipped,
            gateways: self.public_gateways(),
            execution_invalidated,
        })
    }

    pub(crate) fn upsert_runtime(
        &mut self,
        mut runtime: RuntimeInstance,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if matches!(
            self.resolve_runtime_address(&runtime.id),
            super::runtime_address::RuntimeAddress::CohubAgent(_)
        ) {
            let imports = self.imports_with(&runtime.id, runtime.enabled)?;
            return self.save_cohub_imports(imports);
        }
        self.retain_private_runtime_settings(&mut runtime);
        let compaction_key = velune_application_api::MODEL_AUTO_COMPACTION_SETTING;
        runtime.settings.remove(compaction_key);
        if let Some(value) = self
            .runtime_instances
            .iter()
            .find(|stored| stored.id == runtime.id && stored.type_id == runtime.type_id)
            .and_then(|saved| saved.settings.get(compaction_key))
        {
            runtime
                .settings
                .insert(compaction_key.into(), value.clone());
        }
        if let Some(saved) = self
            .runtime_instances
            .iter()
            .find(|stored| stored.id == runtime.id && stored.type_id == runtime.type_id)
        {
            for key in [
                velune_application_api::NEW_CONVERSATION_SETTING,
                velune_application_api::DEFAULT_PERMISSION_SETTING,
            ] {
                if !runtime.settings.contains_key(key)
                    && let Some(value) = saved.settings.get(key)
                {
                    runtime.settings.insert(key.into(), value.clone());
                }
            }
        }
        self.upsert_legacy_harness(runtime)
    }

    pub(crate) fn upsert_runtime_with_execution(
        &mut self,
        mut runtime: RuntimeInstance,
        execution: RuntimeExecution,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if let Some(error) = self.unsupported_cohub_agent_operation(&runtime.id) {
            return Err(error);
        }
        runtime.set_execution(execution)?;
        self.upsert_runtime(runtime)
    }

    pub(crate) fn upsert_acp_runtime(
        &mut self,
        mut runtime: RuntimeInstance,
        execution: RuntimeExecution,
        launch: crate::AcpLaunch,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        runtime.set_acp_launch(launch)?;
        self.upsert_runtime_with_execution(runtime, execution)
    }

    pub(crate) fn delete_runtime(
        &mut self,
        id: String,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.delete_agent_harness(&id)
    }

    pub(crate) fn set_runtime_model_auto_compaction(
        &mut self,
        runtime_id: &str,
        model: crate::ModelSelection,
        setting: Option<velune_conversation::AutoCompactionSetting>,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let mut runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance()
            .clone();
        let mut entries = runtime.model_auto_compactions()?;
        if entries
            .iter()
            .find(|entry| entry.model == model)
            .map(|entry| &entry.setting)
            == setting.as_ref()
        {
            return Ok(crate::RuntimeUpdate {
                harness_executable_health: Some(self.executable_health_map()),
                runtime_instances: self.public_runtime_instances(),
                runtime_types: runtime_types(),
                execution_invalidated: false,
                runtime_availability: self.runtime_availability_map(),
            });
        }
        entries.retain(|entry| entry.model != model);
        if let Some(setting) = setting {
            if matches!(&model, crate::ModelSelection::Managed { .. }) {
                self.validate_model_selection(&runtime, Some(&model))?;
            }
            entries.push(velune_conversation::ModelAutoCompaction { model, setting });
        }
        runtime.set_model_auto_compactions(entries)?;
        if let Some(mut harness) = self
            .agent_harnesses
            .iter()
            .find(|h| h.id == runtime_id)
            .cloned()
        {
            harness.settings = runtime.settings;
            harness.settings.remove("execution");
            self.save_harness(self.agent_runtimes.clone(), harness)
        } else {
            self.upsert_legacy_harness(runtime)
        }
    }

    pub(super) fn refresh_runtime_sessions(
        &mut self,
        changed_sources: &BTreeSet<String>,
        changed_executions: &BTreeSet<String>,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.signal_owner(OwnerEvent::Sessions);
        self.signal_owner(OwnerEvent::Cohub);
        self.signal_owner(OwnerEvent::Scheduled);
        let mut execution_invalidated = false;
        self.for_each_session(|core| {
            let source_ids: Vec<String> = if let Some(projection) = &core.session.logical_projection
            {
                projection
                    .link
                    .segments
                    .iter()
                    .map(|s| s.runtime_instance_id.clone())
                    .collect()
            } else {
                core.native_snapshot()
                    .map(|view| vec![view.conversation.runtime_id])
                    .unwrap_or_default()
            };
            let source_changed = source_ids.iter().any(|id| changed_sources.contains(id));
            let invalidated = source_changed
                || core
                    .session
                    .execution_runtime_id()
                    .is_some_and(|id| changed_executions.contains(id))
                || (matches!(core.session.active_state, ActiveState::History(_))
                    && core.session.projected().is_some_and(|view| {
                        changed_executions.contains(&view.context_runtime_id)
                            && core
                                .resolve_runtime_address(&view.context_runtime_id)
                                .configured_instance()
                                .is_ok_and(|runtime| runtime.type_id == RuntimeKind::Cohub)
                    }));
            if invalidated && core.preserves_connection_configuration() {
                return Ok(());
            }
            if invalidated && core.session.holds_host_runtime() {
                core.session.configuration_changed = true;
                return Ok(());
            }
            execution_invalidated |= invalidated;
            if invalidated {
                core.invalidate_execution()?;
                if source_changed {
                    core.session.active_state = ActiveState::Empty;
                    core.session.logical_projection = None;
                    core.session.model_record_key = None;
                }
            }
            Ok(())
        })?;
        let selection_retired = |id: &String| match self
            .resolve_runtime_address(id)
            .require_available()
        {
            Err(crate::Error::Contract(failure)) => failure.code != "runtime_environment_disabled",
            Err(_) => true,
            Ok(_) => false,
        };
        if self
            .next_turn_runtime_id
            .as_ref()
            .is_some_and(selection_retired)
        {
            self.next_turn_runtime_id = None;
        }
        self.runtime_quota.retain(
            &self
                .runtime_instances
                .iter()
                .filter_map(|runtime| {
                    self.native_quota_source(runtime)
                        .ok()
                        .map(|capture| (runtime.id.clone(), capture))
                })
                .collect(),
        );
        Ok(crate::RuntimeUpdate {
            harness_executable_health: Some(self.executable_health_map()),
            runtime_instances: self.public_runtime_instances(),
            runtime_types: runtime_types(),
            execution_invalidated,
            runtime_availability: self.runtime_availability_map(),
        })
    }

    pub(super) fn persist(&self) -> Result<(), RuntimeError> {
        self.persist_catalog(
            &self.gateways,
            &self.agent_runtimes,
            &self.agent_harnesses,
            &self.workspace_target_generations,
        )
    }

    pub(super) fn persist_catalog(
        &self,
        gateways: &[GatewayConfig],
        runtimes: &[crate::config::AgentRuntime],
        harnesses: &[crate::config::AgentHarness],
        workspace_target_generations: &BTreeMap<String, String>,
    ) -> Result<(), RuntimeError> {
        let config = crate::repository::PersistedConfig {
            schema_version: crate::repository::CURRENT_SCHEMA_VERSION,
            model_templates: self.model_templates.clone(),
            gateways: gateways.to_vec(),
            agent_runtimes: runtimes.to_vec(),
            workspace_target_generations: workspace_target_generations.clone(),
            agent_harnesses: harnesses.to_vec(),
            conversation_browser_group_limit: self
                .client_baseline
                .as_ref()
                .map_or(self.conversation_browser_limits.page, |view| {
                    view.limits.page
                }),
            conversation_browser_total_limit: self
                .client_baseline
                .as_ref()
                .map_or(self.conversation_browser_limits.total, |view| {
                    view.limits.total
                }),
            outline_presentation: self
                .client_baseline
                .as_ref()
                .map_or(self.outline_presentation, |view| view.outline),
            linked_conversation_opening: self
                .client_baseline
                .as_ref()
                .map_or(self.linked_conversation_opening, |view| view.linked_opening),
            usage_display: self
                .client_baseline
                .as_ref()
                .map_or(self.usage_display, |view| view.usage_display),
            context_usage_display: self
                .client_baseline
                .as_ref()
                .map_or(self.context_usage_display, |view| {
                    view.context_usage_display
                }),
            conversation_browser_preferences: self.client_baseline.as_ref().map_or_else(
                || self.conversation_browser_preferences.clone(),
                |view| view.preferences.clone(),
            ),
            status_line: self
                .client_baseline
                .as_ref()
                .map_or_else(|| self.status_line.clone(), |view| view.status.clone()),
        };
        self.repository.store(&config)?;
        Ok(())
    }
}

#[cfg(test)]
mod runtime_start_tests;

pub(super) fn published_runtime(runtime: &RuntimeInstance) -> RuntimeInstance {
    let mut runtime = runtime.clone();
    runtime.settings.remove(ACP_LAUNCH_SETTING);
    runtime
        .settings
        .remove(velune_application_api::COHUB_RUNTIME_AGENTS_SETTING);
    runtime
}
