use super::*;
use velune_agent_runtime::execution::{
    CAGE_GUEST_UNAVAILABLE, CAGE_SHARE_UNMOUNTED, ExecutionTarget,
};
use velune_application_api::{HarnessRuntimeBinding, LocalizedText, RecoveryAction, UserFacing};

pub(in crate::local) fn cage_outage(code: &str) -> bool {
    matches!(code, CAGE_SHARE_UNMOUNTED | CAGE_GUEST_UNAVAILABLE)
}

impl CoreRuntime {
    pub(in crate::local) fn local_cage_key(&self, runtime_id: &str) -> Option<PathBuf> {
        let runtime = self.resolve_runtime_address(runtime_id);
        let execution = self
            .resolve_runtime_execution(runtime.configured_instance().ok()?)
            .ok()?;
        match execution.target {
            ExecutionTarget::ClaudeCageLocal(cage) => Some(cage.binary),
            _ => None,
        }
    }

    pub(crate) fn cage_history_blocked(&self, runtime_id: &str) -> bool {
        self.cage_history_outage(runtime_id).is_some()
    }

    pub(in crate::local) fn cage_history_outage(
        &self,
        runtime_id: &str,
    ) -> Option<std::cell::Ref<'_, crate::HistoryFailure>> {
        let failures = self.history_failures.borrow();
        if !failures
            .iter()
            .any(|issue| cage_outage(&issue.failure.code))
        {
            return None;
        }
        let key = self.local_cage_key(runtime_id);
        std::cell::Ref::filter_map(failures, |failures| {
            failures.iter().find(|failure| {
                cage_outage(&failure.failure.code)
                    && (failure.runtime_id == runtime_id
                        || self
                            .local_cage_key(&failure.runtime_id)
                            .is_some_and(|other| key.as_ref() == Some(&other)))
            })
        })
        .ok()
    }

    pub(super) fn install_cage_outage(&self, mut observation: crate::HistoryFailure) {
        let mut failures = self.history_failures.borrow_mut();
        let key = self.local_cage_key(&observation.runtime_id);
        let same_environment = |failure: &crate::HistoryFailure| {
            failure.runtime_id == observation.runtime_id
                || key.as_ref().is_some_and(|key| {
                    self.local_cage_key(&failure.runtime_id).as_ref() == Some(key)
                })
        };
        if failures
            .iter()
            .any(|failure| cage_outage(&failure.failure.code) && same_environment(failure))
        {
            return;
        }
        failures.retain(|failure| !same_environment(failure));
        observation.stage = HistoryReadStage::Index;
        observation.conversation_id = None;
        observation.failure.phase = "cage_environment".into();
        let disconnected = observation.failure.code == CAGE_SHARE_UNMOUNTED;
        let target = self
            .agent_harnesses
            .iter()
            .find(|harness| harness.id == observation.runtime_id)
            .and_then(|harness| match &harness.runtime_binding {
                HarnessRuntimeBinding::Bound { runtime_id, .. } => Some(runtime_id.clone()),
                _ => None,
            });
        observation.user_facing = Some(UserFacing {
            title: LocalizedText::plain("Cage 运行环境"),
            explanation: LocalizedText::plain(if disconnected {
                "Cage 的下载共享已断开。重新连接需要重启 Cage，会中断正在运行的会话。"
            } else {
                "无法连接 Cage 客机。已缓存的会话仍可查看，连接恢复后会自动更新。"
            }),
            recovery: target
                .filter(|_| disconnected)
                .map(|target| RecoveryAction::OpenSettings { target })
                .into_iter()
                .collect(),
        });
        tracing::warn!(target: "velune_application", event = "runtime_history_read_failed",
            runtime_id = %observation.runtime_id, phase = "cage_environment", code = %observation.failure.code);
        failures.push(observation);
    }
}
