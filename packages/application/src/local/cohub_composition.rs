use super::*;
use crate::conversation::ConversationSnapshot;
use execution_workers::{ExecutionCommandKind, ExecutionSuccess, ExecutionTicket};
use velune_agent_runtime::{
    cohub::{
        self, CohubConfig, CohubEndpointConfig, CohubOpen, CohubPromptKind, CohubPromptReceipt,
        CohubPromptSource, CohubPromptTicket, CohubSession,
    },
    creation::Retained,
    projects::NativeProject,
};

pub(super) struct CohubSubmission {
    pub(super) application: ExecutionTicket,
    pub(super) direct_selection: Option<Option<crate::ModelSelection>>,
    archive: Option<organization::ArchiveBasis>,
    awaiting_native_identity: bool,
}

fn non_empty_setting(runtime: &RuntimeInstance, key: &str) -> Option<String> {
    runtime
        .settings
        .get(key)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

impl CoreRuntime {
    pub(super) fn cohub_history_config(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<CohubConfig, RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let resources_directory = if execution.target.is_local() {
            self.options.resources_directory.clone()
        } else {
            runtime_execution::fixed_remote_resources(
                &execution.target,
                execution.remote_resources_directory.as_deref(),
            )
            .unwrap_or_default()
        };
        self.cohub_configuration_at(runtime, execution, resources_directory, false)
    }

    fn cohub_launch_configuration(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<CohubConfig, RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let resources_directory = if execution.target.is_local() {
            self.options.resources_directory.clone()
        } else {
            self.resolve_effective_remote_resources(
                &execution.target,
                execution.remote_resources_directory.as_deref(),
            )?
        };
        self.cohub_configuration_at(runtime, execution, resources_directory, true)
    }

    pub(super) fn cohub_configuration_at(
        &self,
        runtime: &RuntimeInstance,
        execution: runtime_execution::ResolvedExecution,
        resources_directory: PathBuf,
        launch: bool,
    ) -> Result<CohubConfig, RuntimeError> {
        let (target, os_home) = self.runtime_location_from(runtime, &execution)?;
        let config_dir = Self::native_agent_directory_from(
            runtime,
            &target,
            &execution.home,
            os_home.as_deref(),
        )?
        .or_else(|| {
            os_home
                .as_ref()
                .map(|home| target.join_path(home, Path::new(".config/cohub")))
        });
        let executable = if launch {
            executable_health::resolve_launch(
                &self.launch_health(),
                runtime,
                executable_health::LaunchLocation {
                    target: &target,
                    home: os_home.as_deref(),
                    environment: &execution.environment_settings,
                },
                None,
                false,
                &velune_agent_runtime::probe::ProbeBudget::new(std::time::Duration::from_secs(10)),
            )?
            .runtime
        } else {
            self.checked_runtime(runtime)?
        };
        let config = CohubConfig {
            execution: target,
            environment_settings: execution.environment_settings,
            os_home,
            node_binary: setting_path(&executable, "nodeBinary")?,
            config_dir,
            resources_directory,
            endpoint: CohubEndpointConfig {
                api_base_url: non_empty_setting(runtime, "apiBaseUrl"),
                ws_url: non_empty_setting(runtime, "wsUrl"),
                auth_issuer: non_empty_setting(runtime, "authIssuer"),
                auth_client_id: non_empty_setting(runtime, "authClientId"),
                auth_resource: non_empty_setting(runtime, "authResource"),
                auth_scope: non_empty_setting(runtime, "authScope"),
            },
        };
        // The history worker fills an implicit remote directory before calling
        // Cohub. Configurations with a known directory can be validated here.
        if !config.resources_directory.as_os_str().is_empty() {
            config
                .validate()
                .map_err(|error| RuntimeError::context("Cohub 配置无效", error))?;
        }
        Ok(config)
    }

    pub(super) fn prepare_cohub_execution(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(CohubConfig, runtime_execution::ExecutionPreparation), RuntimeError> {
        let reader = runtime_source::Reader::Cohub(Box::new(self.cohub_history_config(runtime)?));
        let preparation = self.history_preparation(runtime, &reader)?;
        let runtime_source::Reader::Cohub(config) = reader else {
            unreachable!();
        };
        Ok((*config, preparation))
    }

    pub(super) fn ensure_cohub_prepared(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<CohubConfig, RuntimeError> {
        let (mut config, preparation) = self.prepare_cohub_execution(runtime)?;
        if let Some(key) = preparation.prepare()? {
            config.resources_directory = key.directory().to_owned();
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        Ok(config)
    }

    fn prepare_cohub_launch(&self, runtime: &RuntimeInstance) -> Result<CohubConfig, RuntimeError> {
        let config = self.cohub_launch_configuration(runtime)?;
        let preparation = self.cohub_preparation(runtime, &config)?;
        self.prepare_captured_execution(preparation)?;
        Ok(config)
    }

    pub(super) fn cohub_catalog_space(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: Option<&str>,
        project: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        let project = project
            .map(|id| {
                let revision = self.project_library().revision;
                match self.resolve_project_launch(id, &runtime.id, revision)? {
                    velune_application_api::ProjectLaunchLocation::NativeSpace { space_id } => {
                        self.creation_project(runtime, &self.cohub_space_key(runtime, &space_id))
                    }
                    _ => Err(RuntimeError::invalid("项目在此执行目标上没有位置")),
                }
            })
            .transpose()?;
        if project.is_none()
            && let Some(id) = conversation_id
            && self.session.presents(id)
            && self.session.execution_runtime_id() == Some(runtime.id.as_str())
            && let ActiveState::Cohub(session) = &self.session.active_state
            && let Some(space) = session.space_id()
        {
            return Ok(Some(space.to_owned()));
        }
        let native_id = conversation_id
            .map(|id| {
                self.conversation_links
                    .iter()
                    .find(|link| link.id == id)
                    .and_then(|link| link.segments.last())
                    .map_or(id, |segment| &segment.native_conversation_id)
            })
            .and_then(|id| id.strip_prefix(&format!("{}:", runtime.id)));
        let space_id = project
            .as_ref()
            .map(|project| project.id.as_str())
            .or_else(|| {
                native_id
                    .and_then(|id| id.split_once('/'))
                    .map(|(space, _)| space)
            });
        Ok(space_id.map(str::to_owned))
    }

    pub(super) fn prepare_cohub_snapshot(
        &mut self,
        snapshot: &Retained<ConversationSnapshot>,
        selection: Option<&crate::ModelSelection>,
        is_new: bool,
        project: Option<&Retained<NativeProject>>,
    ) -> Result<(), RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&snapshot.conversation.runtime_id)
            .configured_instance()?
            .clone();
        if !self.runtime_execution_enabled(&runtime) {
            return Err(RuntimeError::invalid("此代理已停用"));
        }
        let model_id = match selection {
            Some(crate::ModelSelection::Native { model_id, .. }) => Some(model_id.clone()),
            Some(crate::ModelSelection::Managed { .. }) => {
                return Err(RuntimeError::unsupported(
                    "Cohub 使用云端执行与内置模型目录，不支持 Velune 托管网关模型注入".into(),
                ));
            }
            None => None,
        };
        let config = self.prepare_cohub_launch(&runtime)?;
        let existing_native_id = (!is_new)
            .then(|| {
                snapshot
                    .conversation
                    .id
                    .strip_prefix(&format!("{}:", runtime.id))
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        RuntimeError::invalid_conversation_id(
                            &snapshot.conversation.id,
                            &runtime.id,
                        )
                    })
            })
            .transpose()?;

        let space_id = project.map(|project| project.id.as_str());

        let seed = existing_native_id
            .as_ref()
            .map(|_| self.session.cohub_seed(snapshot));
        let session = telemetry::observe(self.telemetry.as_ref(), "harness.start", || {
            let target = match existing_native_id.as_deref() {
                None => CohubOpen::Draft {
                    space_id,
                    model: model_id,
                },
                Some(native_id) => CohubOpen::Resume {
                    native_id,
                    space_id,
                    model: model_id,
                    seed: seed.as_ref(),
                },
            };
            CohubSession::open(&config, &runtime.id, target)
        })
        .map_err(|error| RuntimeError::context("Cohub 会话连接", error))?;

        let mut resolved = runtime.clone();
        resolved.settings.insert(
            "nodeBinary".into(),
            config.node_binary.to_string_lossy().into_owned(),
        );
        self.install_cohub_execution(Box::new(session), runtime, &resolved)
    }

    fn install_cohub_execution(
        &mut self,
        session: Box<CohubSession>,
        runtime: RuntimeInstance,
        resolved: &RuntimeInstance,
    ) -> Result<(), RuntimeError> {
        let capture = self.capture_launched_session_execution(&runtime, resolved)?;
        self.shutdown_active()?;
        self.session.cohub_observation = Default::default();
        self.install_execution(
            ActiveState::Cohub(session),
            execution::SessionExecution::native(runtime).with_capture(capture),
        );
        self.sync_projection()?;
        Ok(())
    }

    pub(super) fn cohub_control(&mut self) -> Result<&mut CohubSession, RuntimeError> {
        use super::live::CohubObservation;
        if !matches!(self.session.active_state, ActiveState::Cohub(_)) {
            let runtime = self.active_instance()?.clone();
            let history = self
                .owned_native_snapshot()?
                .ok_or_else(|| RuntimeError::invalid("Cohub 会话未打开"))?;
            let reusable = matches!(&self.session.cohub_observation,
                CohubObservation::Live { source, .. } if source.is_current(self));
            if reusable {
                let CohubObservation::Live { bridge, .. } =
                    std::mem::take(&mut self.session.cohub_observation)
                else {
                    unreachable!("live Cohub observation");
                };
                self.install_cohub_execution(bridge, runtime.clone(), &runtime)?;
            } else {
                let retained = history.try_clone()?.into_retained();
                self.prepare_cohub_snapshot(&retained, None, false, None)?;
            }
            self.retain_resume_history(history);
        }
        let ActiveState::Cohub(bridge) = &mut self.session.active_state else {
            return Err(RuntimeError::invalid("Cohub 会话未连接"));
        };
        Ok(bridge)
    }

    pub(super) fn is_cohub_context(&self) -> bool {
        self.session.side.is_none()
            && self.active_instance().is_ok_and(|runtime| {
                self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Cohub
            })
    }

    pub(super) fn edit_cohub_queue(
        &mut self,
        id: &str,
        steer: bool,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let turn_id = id
            .strip_prefix("cohub-queued:")
            .expect("Cohub queue identity");
        if steer
            && self.native_snapshot().is_some_and(|snapshot| {
                snapshot
                    .follow_up
                    .queue
                    .iter()
                    .any(|item| item.id == id && item.pending_steer)
            })
        {
            return self.snapshot_result();
        }
        self.validate_cohub_queue_action(id, steer)?;
        self.cohub_control()?;
        let turn_id = turn_id.to_owned();
        self.start_live_operation(LiveOperation::CohubQueueControl, move |state| {
            let ActiveState::Cohub(bridge) = state else {
                unreachable!("Cohub queue control")
            };
            let result = if steer {
                bridge.steer_queued_turn(&turn_id)
            } else {
                bridge.cancel_queued_turn(&turn_id)
            };
            result.map_err(|error| RuntimeError::runtime_operation("Cohub 排队消息", error.into()))
        })?;
        self.snapshot_result()
            .map_err(|error| RuntimeError::after_delivery(error))
    }

    pub(super) fn steer_cohub_prompt(
        &mut self,
        input: &pi::TurnInput,
        files: &[PathBuf],
        operation_id: Option<&str>,
        space: Option<&str>,
        agent: Option<&velune_application_api::CohubAgent>,
    ) -> Result<(), RuntimeError> {
        let ticket = self.cohub_submission_ticket(ExecutionCommandKind::Steer)?;
        let bridge = self.cohub_control()?;
        bridge.set_prompt_scope(space, agent.map(|agent| agent.runtime_id.as_str()));
        let prompt = bridge
            .begin_prompt(
                CohubPromptKind::Steer,
                CohubPromptSource::Human,
                input,
                files,
                operation_id,
            )
            .map_err(|error| RuntimeError::runtime_operation("插入消息", error.into()))?;
        self.track_cohub_submission(prompt, ticket, None, None);
        Ok(())
    }

    pub(super) fn cohub_queue_route(
        &self,
        session: &session::Session,
        target_runtime_id: &str,
    ) -> Result<bool, RuntimeError> {
        let (target, _) = self
            .resolve_runtime_address(target_runtime_id)
            .require_available()?
            .into_execution();
        Ok(self.can_queue_cohub(session, target.instance()))
    }

    pub(super) fn can_queue_cohub(
        &self,
        session: &session::Session,
        target: &RuntimeInstance,
    ) -> bool {
        target.type_id == RuntimeKind::Cohub
            && (session.turn_running() || !session.cohub_submissions.is_empty())
            && session.side.is_none()
            && self.session_instance(session).is_ok_and(|runtime| {
                runtime.id == target.id && self.runtime_execution_enabled(runtime)
            })
    }

    pub(super) fn queue_cohub_followup(
        &mut self,
        options: super::model_selection::TurnOptions,
        turn: &crate::ComposedTurn,
        submission_id: Option<&str>,
        files: Option<&super::attachments::StagedAttachments>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let model = match options.selection() {
            Some(crate::ModelSelection::Native { model_id, .. }) => Some(model_id.as_str()),
            _ => None,
        };
        let message = self.prepare_active_turn_message(turn, files)?;
        message.require_content()?;
        let input = pi::TurnInput {
            text: message.text,
            effort: options.effort().map(str::to_owned),
            permission_mode: options.permission_mode().map(str::to_owned),
            images: message.images,
        };
        let ticket = self.cohub_submission_ticket(ExecutionCommandKind::QueueAdd)?;
        let model = model.map(str::to_owned);
        let bridge = self.cohub_control()?;
        bridge.set_turn_agent(
            options
                .cohub_agent()
                .map(|agent| (agent.id(), agent.harness.clone())),
        );
        bridge.set_prompt_scope(
            options.cohub_space(),
            options.cohub_agent().map(|agent| agent.runtime_id.as_str()),
        );
        let prompt = bridge
            .begin_prompt(
                CohubPromptKind::Queue {
                    model: model.as_deref(),
                },
                CohubPromptSource::Human,
                &input,
                &message.cohub_files,
                submission_id,
            )
            .map_err(|error| RuntimeError::runtime_operation("Cohub 排队发送", error.into()))?;
        self.track_cohub_submission(prompt, ticket, None, None);
        self.snapshot_result()
    }

    pub(super) fn cohub_submission_ticket(
        &self,
        kind: ExecutionCommandKind,
    ) -> Result<ExecutionTicket, RuntimeError> {
        self.native_submission_ticket(kind)?
            .ok_or_else(|| RuntimeError::invalid("Cohub 输入缺少执行票据"))
    }

    pub(super) fn track_cohub_submission(
        &mut self,
        prompt: CohubPromptTicket,
        application: ExecutionTicket,
        direct_selection: Option<Option<crate::ModelSelection>>,
        archive: Option<organization::ArchiveBasis>,
    ) {
        let awaiting_native_identity = direct_selection.is_some()
            && matches!(&self.session.active_state, ActiveState::Cohub(bridge) if bridge.native_id().is_none());
        self.session.cohub_submissions.insert(
            prompt,
            CohubSubmission {
                application,
                direct_selection,
                archive,
                awaiting_native_identity,
            },
        );
        self.mark_execution_started(application);
    }

    fn record_cohub_creation(&mut self) -> Result<(), RuntimeError> {
        if let ActiveState::Cohub(session) = &self.session.active_state
            && let Some((native_id, initiator)) = session.created_initiator()
        {
            let id = format!(
                "{}:{native_id}",
                self.session
                    .execution_runtime_id()
                    .expect("Cohub execution")
            );
            self.record_active_file_origin(&id)
                .map_err(|error| RuntimeError::after_delivery(error))?;
            self.record_conversation_initiator(&id, initiator)
                .map_err(|error| RuntimeError::after_delivery(error))?;
            if let ActiveState::Cohub(session) = &mut self.session.active_state {
                session.clear_created_initiator();
            }
        }
        Ok(())
    }

    pub(super) fn advance_cohub_submissions(&mut self, retiring: bool) {
        if self.session.cohub_submissions.is_empty() {
            return;
        }
        let ActiveState::Cohub(bridge) = &mut self.session.active_state else {
            return;
        };
        let results = bridge.take_prompt_results(retiring);
        let native_id = bridge
            .reported_native_id()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        if let Some(native_id) = native_id {
            let runtime_id = self
                .session
                .execution_runtime_id()
                .expect("Cohub execution");
            let id = format!("{runtime_id}:{native_id}");
            for submission in self.session.cohub_submissions.values_mut() {
                if std::mem::take(&mut submission.awaiting_native_identity) {
                    self.cohub_created_identities
                        .push((submission.application, id.clone()));
                }
            }
        }
        for (prompt, result) in results {
            let submission = self
                .session
                .cohub_submissions
                .remove(&prompt)
                .expect("Cohub submission ticket");
            let result =
                result.map_err(|error| RuntimeError::runtime_operation("Cohub 提交", error.into()));
            let result = self.finish_cohub_submission(
                submission.direct_selection,
                submission.archive,
                result,
            );
            self.execution_results
                .insert(submission.application, result);
        }
        if !retiring {
            self.release_failed_cohub_send();
        }
    }

    pub(crate) fn take_cohub_created_identities(&mut self) -> Vec<(ExecutionTicket, String)> {
        std::mem::take(&mut self.cohub_created_identities)
    }

    fn finish_cohub_submission(
        &mut self,
        direct_selection: Option<Option<crate::ModelSelection>>,
        archive: Option<organization::ArchiveBasis>,
        result: Result<CohubPromptReceipt, RuntimeError>,
    ) -> Result<ExecutionSuccess, RuntimeError> {
        let accepted =
            result.is_ok() || result.as_ref().is_err_and(RuntimeError::delivery_accepted);
        let creation = self.record_cohub_creation();
        let direct = direct_selection.is_some();
        if let Some(selection) = direct_selection {
            if accepted {
                self.session.model_selection = Some(selection);
                self.session.cancel_requested = false;
                self.follow_started_turn();
                if self.turn_running() {
                    self.started_turn_observation();
                }
            } else if let Err(error) = &result {
                self.session.transcript_projection.withdraw_request();
                self.complete_failed_turn_observation(
                    if error.delivery_unknown() {
                        velune_telemetry::Outcome::Unknown
                    } else {
                        velune_telemetry::Outcome::Failure
                    },
                    error,
                );
            }
        }
        let unarchive =
            if direct && accepted && !result.as_ref().is_ok_and(|receipt| receipt.queued) {
                self.apply_accepted_unarchive(archive)
            } else {
                Ok(())
            };
        let result = result.and_then(|accepted| {
            creation?;
            let submitted = direct.then(|| format!("cohub-user:{}", accepted.turn_id));
            let receipt = if accepted.queued {
                crate::SubmissionReceipt::Queued {
                    queue_id: format!("cohub-queued:{}", accepted.turn_id),
                }
            } else {
                crate::SubmissionReceipt::Sending
            };
            Ok(ExecutionSuccess::Cohub {
                conversation_id: self
                    .session
                    .conversation_id()
                    .expect("Cohub conversation")
                    .to_owned(),
                submitted,
                receipt: Some(receipt),
            })
        });
        Self::with_unarchive_result(result, unarchive)
    }

    pub(super) fn rename_cohub_conversation(
        &self,
        runtime: &RuntimeInstance,
        native_id: &str,
        title: &str,
    ) -> Result<(), RuntimeError> {
        let config = self.ensure_cohub_prepared(runtime)?;
        cohub::rename_session(&config, native_id, title).map_err(|error| {
            super::conversations::native_management_error("Cohub 会话重命名", error.into())
        })
    }

    pub(super) fn archive_cohub_conversation(
        &self,
        runtime: &RuntimeInstance,
        native_id: &str,
        archived: bool,
    ) -> Result<(), RuntimeError> {
        let config = self.ensure_cohub_prepared(runtime)?;
        cohub::set_archived(&config, native_id, archived).map_err(|error| {
            super::conversations::native_management_error("Cohub 会话归档状态修改", error.into())
        })
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use velune_telemetry::{ClientTelemetry, TelemetryIdentity, test_receiver::Server};
    use velune_test_support::TempRoot;

    #[test]
    fn unknown_delivery_keeps_error_type_on_cohub_turn() {
        let root = TempRoot::new("cohub-delivery-telemetry");
        let home = root.dir("home");
        let receiver = Server::open(false);
        let telemetry = ClientTelemetry::open_service(
            &home,
            TelemetryIdentity::new("test", "fixture").unwrap(),
            Some(receiver.profile()),
        )
        .unwrap();
        let mut app = crate::Application::open(crate::Options {
            home_directory: home,
            resources_directory: root.dir("resources"),
        })
        .unwrap();
        app.runtime.set_telemetry(telemetry.clone());
        app.runtime.begin_turn_observation();
        let error = app
            .runtime
            .finish_cohub_submission(
                Some(None),
                None,
                Err(RuntimeError::operation_indeterminate(
                    "fixture: no prompt receipt",
                )),
            )
            .err()
            .unwrap();
        assert!(error.delivery_unknown());
        assert!(telemetry.flush());
        assert_eq!(
            receiver.operation_outcomes("execution.turn"),
            [("unknown".into(), Some("outcome_unknown".into()))]
        );
    }
}
