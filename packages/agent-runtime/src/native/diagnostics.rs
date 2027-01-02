use super::*;
use sha2::{Digest, Sha256};

fn diagnostic_id(identity: &str) -> String {
    format!("{:x}", Sha256::digest(identity.as_bytes()))
}

impl NativeSession {
    pub(super) fn diagnostic_conversation(&self) -> Option<String> {
        self.snapshot
            .as_ref()
            .map(|snapshot| diagnostic_id(&snapshot.conversation.id))
            .or_else(|| self.native_id.as_deref().map(diagnostic_id))
    }

    pub(super) fn diagnostic_process(&self, phase: &'static str, reason: &'static str) {
        let conversation = self.diagnostic_conversation();
        let native = self.native_id.as_deref().map(diagnostic_id);
        tracing::info!(target: "velune_agent_runtime", event = "native_process_lifecycle",
            phase, reason, runtime_type = %self.config.kind.runtime_kind(),
            source_id = %diagnostic_id(&format!("{}:{}", self.config.execution.target_identity_key(), self.config.agent_dir.display())),
            session_epoch = %self.epoch, process_id = self.rpc.diagnostic_process_id(),
            logical_conversation_id_sha256 = conversation.as_deref(),
            native_identity_sha256 = native.as_deref(), item_count = 1u64);
    }

    pub(super) fn diagnostic_task_notification(
        &self,
        event: &'static str,
        phase: &'static str,
        run: &str,
        reason: &'static str,
    ) {
        tracing::info!(target: "velune_agent_runtime", event, phase, reason,
            runtime_type = %self.config.kind.runtime_kind(),
            source_id = %diagnostic_id(&format!("{}:{}", self.config.execution.target_identity_key(), self.config.agent_dir.display())),
            session_epoch = %self.epoch, process_id = self.rpc.diagnostic_process_id(),
            logical_conversation_id_sha256 = self.diagnostic_conversation().as_deref(),
            reminder_id = %diagnostic_id(run), item_count = 1u64);
    }

    pub(super) fn diagnostic_retry(
        &self,
        reason: &'static str,
        attempt: Option<u64>,
        delay_ms: Option<u64>,
        http_status: Option<u64>,
    ) {
        tracing::warn!(target: "velune_agent_runtime", event = "native_retry",
            phase = "waiting", reason, runtime_type = %self.config.kind.runtime_kind(),
            source_id = %diagnostic_id(&format!("{}:{}", self.config.execution.target_identity_key(), self.config.agent_dir.display())),
            session_epoch = %self.epoch, process_id = self.rpc.diagnostic_process_id(),
            logical_conversation_id_sha256 = self.diagnostic_conversation().as_deref(),
            attempt, delay_ms, http_status, item_count = 1u64);
    }
}
