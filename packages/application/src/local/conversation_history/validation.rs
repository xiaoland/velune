use super::*;

impl CoreRuntime {
    pub(crate) fn report_history_validation<T>(
        &mut self,
        runtime_id: &str,
        id: &str,
        external: bool,
        result: Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        let result = if external {
            result.map_err(|error| {
                let mut failure = crate::Failure::from(&error);
                if crate::local::browsing::cage_outage(&failure.code)
                    && let Ok(runtime) = self
                        .resolve_runtime_address(runtime_id)
                        .configured_instance()
                {
                    self.observe_history_read(
                        runtime,
                        crate::HistoryReadStage::Index,
                        Some(&error),
                    );
                }
                if failure.failure_class != crate::FailureClass::Stale
                    && failure.code != "history_refresh_busy"
                {
                    failure.message = format!(
                        "远端历史暂时无法确认，已显示的内容可能过期。{}",
                        failure.message
                    );
                    failure.phase = "history_source_validation".into();
                }
                RuntimeError::from(failure)
            })
        } else {
            result
        };
        if self.session.presents(id)
            && matches!(self.session.active_state, ActiveState::History(_))
            && let Err(error) = &result
            && let failure = crate::Failure::from(error)
            && failure.failure_class != crate::FailureClass::Stale
            && failure.code != "history_refresh_busy"
        {
            self.session.history_validation_failure = Some(failure);
            self.retry_history_validation(id);
        }
        result
    }
}

pub(in crate::local) fn history_refresh_busy() -> RuntimeError {
    RuntimeError::from(
        crate::Failure::new(
            crate::FailureClass::Busy,
            "当前会话由执行连接维护，暂时无法重新读取历史",
        )
        .with_code("history_refresh_busy"),
    )
}
