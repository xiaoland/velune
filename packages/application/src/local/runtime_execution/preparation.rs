use super::*;

impl CoreRuntime {
    pub(in crate::local) fn execution_preparation(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(ExecutionContext, ExecutionPreparation), RuntimeError> {
        let read = self.read_execution_context(runtime)?;
        let budget = ProbeBudget::new(DEFAULT_RESOURCES_PROBE_TIMEOUT);
        let context = read.resolve(None, &budget).inspect_err(|_| {
            self.forget_remote_resources(&read.target);
        })?;
        let preparation = read.preparation(&context)?;
        self.observe_remote_resources(
            &context.target,
            read.configured_resources.as_deref(),
            &context.resources,
        );
        Ok((context, preparation))
    }

    pub(in crate::local) fn cohub_preparation(
        &self,
        runtime: &RuntimeInstance,
        config: &velune_agent_runtime::cohub::CohubConfig,
    ) -> Result<ExecutionPreparation, RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let mut preparation = ExecutionPreparation::for_home(
            &execution.target,
            &execution.home,
            config.os_home.as_deref(),
        );
        if !preparation.directories.is_empty()
            && let Some(dir) = &config.config_dir
        {
            preparation.directories.push(dir.clone());
        }
        if !execution.target.is_local() {
            preparation.capture_remote_resources(
                config.resources_directory.clone(),
                config.config_dir.as_deref(),
                config.os_home.as_deref(),
                &self.options.resources_directory,
                &self.prepared_remote_resources.borrow(),
            )?;
        }
        Ok(preparation)
    }

    pub(in crate::local) fn history_preparation(
        &self,
        runtime: &RuntimeInstance,
        reader: &runtime_source::Reader,
    ) -> Result<ExecutionPreparation, RuntimeError> {
        use runtime_source::Reader;
        let execution = self.resolve_runtime_execution(runtime)?;
        let (target, os_home) = self.runtime_location_from(runtime, &execution)?;
        let mut preparation =
            ExecutionPreparation::for_home(&target, &execution.home, os_home.as_deref());
        let agent_dir = match reader {
            Reader::Native(config) => Some(config.home.clone()),
            Reader::Pi(config) => config.agent_dir.clone(),
            Reader::Cohub(config) => config.config_dir.clone(),
            Reader::Acp(_) => return Ok(preparation),
        };
        if !preparation.directories.is_empty()
            && let Some(dir) = &agent_dir
        {
            preparation.directories.push(dir.clone());
        }
        // Claude's history reader travels with the request. Session launch
        // still prepares the remote helpers it actually uses.
        if matches!(reader, Reader::Native(config) if config.kind == RuntimeKind::ClaudeCode) {
            return Ok(preparation);
        }
        if !target.is_local() {
            let known_resources = self.prepared_remote_resources.borrow();
            if let Some(directory) =
                fixed_remote_resources(&target, execution.remote_resources_directory.as_deref())
            {
                preparation.capture_remote_resources(
                    directory,
                    agent_dir.as_deref(),
                    os_home.as_deref(),
                    &self.options.resources_directory,
                    &known_resources,
                )?;
            } else {
                preparation.resources = Some(RemoteResourcesPreparation::Default(
                    DefaultResourcesPreparation {
                        agent_dir,
                        os_home,
                        local_resources: self.options.resources_directory.clone(),
                        known_resources: known_resources.clone(),
                        previous_observation: self.remote_resources_observation(
                            &target,
                            execution.remote_resources_directory.as_deref(),
                        ),
                    },
                ));
            }
        }
        Ok(preparation)
    }
}
