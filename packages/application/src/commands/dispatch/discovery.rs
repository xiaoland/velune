use super::*;
use command_groups::Discovery;

impl Application {
    pub(super) fn dispatch_discovery(&mut self, command: Discovery) -> Result<Response, Error> {
        Ok(match command {
            Discovery::ReadRuntimeDiscoveryHints {
                user_home,
                overrides,
            } => Response::ReadRuntimeDiscoveryHints(crate::runtime_discovery::hints(
                &user_home, overrides,
            )?),
            Discovery::ReadHarnessExecutableHealth => {
                Response::ReadHarnessExecutableHealth(self.runtime.executable_health_map())
            }
            Discovery::RedetectRuntimeExecutable { runtime, field } => {
                Response::RedetectRuntimeExecutable(self.allowed_during_login(|core| {
                    core.executable_probe_for_published(&runtime)?
                        .candidates(field)
                })?)
            }
            Discovery::DiscoverAgentHarnesses { runtime_id } => Response::DiscoverAgentHarnesses(
                self.allowed_during_login(|core| core.discover_agent_harnesses(&runtime_id))?,
            ),
            Discovery::DiscoverRuntimes { .. } => {
                return Err(Failure::invalid("工作区命令需要后台执行").into());
            }
        })
    }
}
