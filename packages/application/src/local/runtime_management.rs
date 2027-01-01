use super::*;
use velune_agent_runtime::management;

impl CoreRuntime {
    pub(super) fn management_config(
        &self,
        runtime_id: &str,
    ) -> Result<management::Config, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance();
        let (execution, os_home) = self.runtime_location(runtime)?;
        let agent_dir = self.native_agent_directory(runtime, &execution, os_home.as_deref())?;
        Ok(management::Config {
            runtime: runtime.type_id,
            execution,
            os_home,
            agent_dir,
            cwd: None,
        })
    }
}
