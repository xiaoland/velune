//! The host's own answer to "what is this session": assembled where the
//! conversation, its runtime, its usage and its native record all live, so a
//! paired phone shows the host's facts rather than whatever it cached.
use super::*;
use velune_application_api::{
    ConversationUsage, HarnessRuntimeBinding, RuntimeTransport, SessionInfo, SessionInfoSource,
};

impl CoreRuntime {
    pub(crate) fn session_info(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<SessionInfo, RuntimeError> {
        let snapshot = self.queried_snapshot(runtime_id, conversation_id)?;
        let native_store = self.native_store(runtime_id, conversation_id);
        // 已打开的本地 Codex 窗口带有原生元数据。仅在同一来源、记录仍在、
        // 未发生待核对的文件变化时使用它，避免为了显示信息再次启动 app-server。
        let listed = if let Some(snapshot) = &snapshot
            && let Some(window) = &self.session.history_window
            && window.source.kind() == RuntimeKind::Codex166
            && window.source.runtime_id() == runtime_id
            && window.source.is_current(self)
            && native_store
                .as_ref()
                .is_some_and(|store| store.bytes.is_some())
            && !self.session.history_requires_reload
            && self
                .session
                .source
                .as_ref()
                .is_none_or(|watch| watch.refresh_pending.is_none() && !watch.refresh_requested)
        {
            self.listed(&organization::ListedSource {
                summary: snapshot.conversation.clone().into(),
                archived_natively: false,
                provisional: false,
            })
        } else {
            self.find_conversation(conversation_id.to_owned())?
                .ok_or_else(|| RuntimeError::not_found("会话", conversation_id))?
        };
        let window = snapshot
            .as_ref()
            .map(|snapshot| self.delivery_window(snapshot));
        let usage = snapshot.as_ref().map(|snapshot| {
            window
                .as_ref()
                .and_then(|window| window.usage.clone())
                .unwrap_or_else(|| ConversationUsage::of(&snapshot.transcript_turns))
        });
        let parent_title = match &listed.conversation.parent_conversation_id {
            Some(parent) => self.find_conversation(parent.clone())?.and_then(|parent| {
                parent
                    .conversation
                    .title
                    .display_text_if_named()
                    .map(str::to_owned)
            }),
            None => None,
        };
        let source = SessionInfoSource {
            environment: self.session_environment(runtime_id),
            usage,
            native_store,
            parent_title,
            utc_offset_minutes: local_utc_offset_minutes(),
            listed,
        };
        Ok(velune_application_api::session_info(&source))
    }

    fn session_environment(&self, runtime_id: &str) -> Option<String> {
        if let Some(harness) = self
            .agent_harnesses
            .iter()
            .find(|harness| harness.id == runtime_id)
        {
            let HarnessRuntimeBinding::Bound { runtime_id, .. } = &harness.runtime_binding else {
                return None;
            };
            return self
                .agent_runtimes
                .iter()
                .find(|environment| &environment.id == runtime_id)
                .map(|environment| environment.name.clone());
        }
        let runtime = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == runtime_id)?;
        if runtime.type_id == RuntimeKind::Cohub {
            return Some(format!("Cohub ({})", runtime.name));
        }
        match runtime.execution().ok()?.transport {
            RuntimeTransport::Local => host_name(),
            RuntimeTransport::Ssh { destination, .. } => Some(destination),
        }
    }
}

fn host_name() -> Option<String> {
    let output = velune_process::command("hostname").output().ok()?;
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn local_utc_offset_minutes() -> i32 {
    // SAFETY: localtime_r only writes the zeroed tm we hand it.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut parts: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut parts).is_null() {
            return 0;
        }
        i32::try_from(parts.tm_gmtoff / 60).unwrap_or(0)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn local_utc_offset_minutes() -> i32 {
    0
}
