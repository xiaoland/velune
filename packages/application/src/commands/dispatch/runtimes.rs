use super::*;
use command_groups::Runtimes;

impl Application {
    pub(super) fn dispatch_runtimes(&mut self, command: Runtimes) -> Result<Response, Error> {
        Ok(match command {
            Runtimes::ListAgentRuntimes => {
                Response::ListAgentRuntimes(self.allowed_during_login(|core| {
                    Ok(core.capture_agent_runtime_summaries().read())
                })?)
            }
            Runtimes::ReadAgentRuntime { runtime_id } => {
                Response::ReadAgentRuntime(self.allowed_during_login(|core| {
                    core.capture_agent_runtime_view(&runtime_id)?.read()
                })?)
            }
            Runtimes::UpsertAgentRuntime { runtime } => Response::UpsertAgentRuntime(
                self.standard(|core| core.upsert_agent_runtime(runtime))?,
            ),
            Runtimes::DeleteAgentRuntime { runtime_id } => Response::DeleteAgentRuntime(
                self.standard(|core| core.delete_agent_runtime(&runtime_id))?,
            ),
            Runtimes::ConfigureAgentRuntime {
                runtime_id,
                settings,
            } => Response::ConfigureAgentRuntime(
                self.standard(|core| core.configure_agent_runtime(&runtime_id, settings))?,
            ),
            Runtimes::ReconcileAgentRuntimeConfiguration { runtime_id } => {
                Response::ReconcileAgentRuntimeConfiguration(
                    self.standard(|core| core.reconcile_agent_runtime_configuration(&runtime_id))?,
                )
            }
            Runtimes::ControlAgentRuntime { runtime_id, action } => Response::ControlAgentRuntime(
                self.standard(|core| core.control_agent_runtime_lifecycle(&runtime_id, action))?,
            ),
            Runtimes::SetAgentRuntimeCredential { runtime_id, token } => {
                self.standard(|core| core.set_agent_runtime_bearer(&runtime_id, token.bearer()))?;
                Response::SetAgentRuntimeCredential
            }
            Runtimes::ClearAgentRuntimeCredential { runtime_id } => {
                self.standard(|core| core.clear_agent_runtime_bearer(&runtime_id))?;
                Response::ClearAgentRuntimeCredential
            }
            Runtimes::IdentifyAgentRuntime { .. }
            | Runtimes::ProbeAgentRuntime { .. }
            | Runtimes::ProbeAgentRuntimeDraft { .. } => {
                return Err(Failure::invalid("工作区命令需要后台执行").into());
            }
            Runtimes::ListAgentHarnesses => Response::ListAgentHarnesses(
                self.allowed_during_login(|core| Ok(core.agent_harness_catalog()))?,
            ),
            Runtimes::UpsertAgentHarness { harness } => Response::UpsertAgentHarness(
                self.standard(|core| core.save_agent_harness(harness))?,
            ),
            Runtimes::DeleteAgentHarness { harness_id } => Response::DeleteAgentHarness(
                self.standard(|core| core.delete_agent_harness(&harness_id))?,
            ),
            Runtimes::UpsertRuntime { runtime } => {
                Response::UpsertRuntime(self.standard(|core| core.upsert_runtime(runtime))?)
            }
            Runtimes::UpsertRuntimeWithExecution { runtime, execution } => {
                Response::UpsertRuntimeWithExecution(
                    self.standard(|core| core.upsert_runtime_with_execution(runtime, execution))?,
                )
            }
            Runtimes::UpsertAcpRuntime {
                runtime,
                execution,
                launch,
            } => Response::UpsertAcpRuntime(
                self.standard(|core| core.upsert_acp_runtime(runtime, execution, launch))?,
            ),
            Runtimes::SetRuntimeModelAutoCompaction {
                runtime_id,
                model,
                setting,
            } => Response::SetRuntimeModelAutoCompaction(self.standard(|core| {
                core.set_runtime_model_auto_compaction(&runtime_id, model, setting)
            })?),
            Runtimes::ReadAcpLaunch { runtime_id } => {
                Response::ReadAcpLaunch(self.standard(|core| core.acp_launch(runtime_id))?)
            }
            Runtimes::ReadAcpRuntimeInfo { runtime_id } => Response::ReadAcpRuntimeInfo(
                self.standard(|core| core.acp_runtime_info(runtime_id))?,
            ),
            Runtimes::ReadAcpSessionConfig {
                runtime_id,
                conversation_id,
            } => Response::ReadAcpSessionConfig(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Blocks,
                |core| core.acp_session_config(&runtime_id, &conversation_id, None),
            )?),
            Runtimes::SetAcpSessionConfig {
                runtime_id,
                conversation_id,
                config_id,
                value,
            } => Response::SetAcpSessionConfig(self.runtime.serve_live_control(
                Focus::Conversation(conversation_id.clone()),
                |core| {
                    core.acp_session_config(&runtime_id, &conversation_id, Some((config_id, value)))
                },
            )?),
            Runtimes::DeleteRuntime { id } => {
                Response::DeleteRuntime(self.standard(|core| core.delete_runtime(id))?)
            }
            Runtimes::SelectRuntime { id } => {
                Response::SelectRuntime(self.standard(|core| core.select_runtime(id))?)
            }
            Runtimes::ReadRuntimeExecution { runtime_id } => Response::ReadRuntimeExecution(
                self.standard(|core| core.runtime_execution(runtime_id))?,
            ),
            Runtimes::ReadRuntimeHomeDirectory { runtime_id } => {
                Response::ReadRuntimeHomeDirectory(
                    self.standard(|core| core.runtime_home_directory(runtime_id))?,
                )
            }
        })
    }
}
