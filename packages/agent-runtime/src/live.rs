use crate::conversation::{
    ConversationHead, ConversationSnapshot, ConversationSummary, RuntimeInteractionReply,
};
use crate::creation::{DataRetention, Retained};
use crate::send_plan::{LiveChanges, RelaunchCause, SendHold, SendPlan, SendSettings};
use crate::work::WorkStatus;
use crate::{TurnInput, acp, native, pi_session::PiSession};

pub type LiveError = Box<dyn std::error::Error + Send + Sync>;
pub type LiveResult = Result<(), LiveError>;
pub(crate) const BACKGROUND_STOP_UNAVAILABLE: &str = "此运行时没有后台工作停止接口";

/// Background work and task control, also available while the interactive worker is frozen.
pub trait BackgroundWork {
    fn refresh_background_tasks(&mut self, _manual: bool) -> LiveResult {
        Ok(())
    }
    fn background_tasks(
        &self,
    ) -> Result<Retained<crate::conversation::BackgroundTaskList>, LiveError> {
        Ok(Retained::from_parts(
            Default::default(),
            DataRetention::default(),
        ))
    }
    fn background_output_revision(&self) -> u64 {
        0
    }
    fn read_background_task_output(
        &mut self,
        _task: &str,
        _request: Option<&str>,
    ) -> Result<Retained<crate::conversation::BackgroundTaskOutput>, LiveError> {
        Err("此运行时不能读取后台任务输出".into())
    }
    fn stop_background_task(&mut self, _task: &str) -> LiveResult {
        Err("此运行时不能独立停止后台任务".into())
    }
    /// Running sub-agents as the runtime streams them.
    fn sub_agent_live(&self) -> Vec<crate::conversation::SubAgentLive> {
        Vec::new()
    }
    fn work(&self) -> Result<Retained<Vec<crate::work::BackgroundTask>>, LiveError> {
        Ok(Retained::from_parts(Vec::new(), DataRetention::default()))
    }
    fn work_status(&self) -> WorkStatus;
    fn can_stop_background(&self) -> bool {
        false
    }
    fn stop_background(&mut self) -> LiveResult {
        Err(BACKGROUND_STOP_UNAVAILABLE.into())
    }
    fn can_stop_child(&self, _id: &str) -> bool {
        false
    }
    fn stop_child(&mut self, _id: &str) -> LiveResult {
        Err("此运行时不支持独立停止子会话".into())
    }
}

/// Interactive turn and connection lifetime. Background work can outlive a turn.
pub trait LiveConversation: BackgroundWork {
    fn register_waker(&self, _waker: &std::task::Waker) {}
    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        None
    }

    /// The identifier established by the runtime, in the application namespace.
    fn confirmed_conversation_id(&self) -> Option<std::borrow::Cow<'_, str>> {
        None
    }

    fn snapshot(&self) -> Option<&ConversationSnapshot>;
    fn head(&self) -> Option<ConversationHead> {
        self.snapshot().map(ConversationHead::from_snapshot)
    }
    fn owned_snapshot(&self) -> Result<Option<Retained<ConversationSnapshot>>, LiveError>;
    fn turn_running(&self) -> bool;
    fn supports_reopen(&self) -> bool;
    fn connection_closed(&self) -> bool {
        false
    }
    fn survives_host_exit(&self) -> bool {
        false
    }
    fn detached_handle(&self) -> Option<&crate::execution::DetachedSessionHandle> {
        None
    }
    fn has_pending_requests(&self) -> bool {
        false
    }
    fn has_pending_metadata(&self) -> bool {
        false
    }
    fn set_conversation(&mut self, conversation: Retained<ConversationSummary>);
    fn rename(&mut self, _title: &str) -> LiveResult {
        Err("此运行时没有原生会话重命名接口".into())
    }
    fn poll(&mut self) -> LiveResult;
    fn send_plan(&self, settings: &SendSettings<'_>) -> SendPlan {
        if self.connection_closed() {
            SendPlan::Launch
        } else if self.turn_running() {
            SendPlan::Hold {
                reason: SendHold::Foreground,
            }
        } else if settings.preparation_changed || settings.selection_changed() {
            SendPlan::Relaunch {
                cause: RelaunchCause::PreparationChanged,
            }
        } else {
            SendPlan::Write {
                live_changes: LiveChanges::None,
            }
        }
    }
    fn send(&mut self, input: &TurnInput) -> LiveResult;
    fn send_planned(&mut self, input: &TurnInput, _plan: SendPlan) -> LiveResult {
        self.send(input)
    }
    fn cancel(&mut self) -> LiveResult;
    fn shutdown(&mut self) -> LiveResult;
    fn detach(&mut self) -> LiveResult {
        self.shutdown()
    }
    fn can_steer(&self) -> bool {
        false
    }
    fn accepts_steer_permission(&self, _mode: &str) -> bool {
        true
    }
    fn steer(&mut self, _input: &TurnInput) -> LiveResult {
        Err("此运行时当前不能插入消息".into())
    }
    fn can_compact(&self) -> bool {
        false
    }
    fn compact(&mut self) -> LiveResult {
        Err("此运行时不支持主动压缩上下文".into())
    }
    fn reply(&mut self, _interaction_id: &str, _reply: RuntimeInteractionReply) -> LiveResult {
        Err("此运行时没有待回复的请求".into())
    }
}

impl dyn LiveConversation + '_ {
    /// Drive an acknowledged interrupt to its terminal event on the execution
    /// worker. The owner restores its session waker when the worker returns.
    /// Active background work stays visible for the caller to reject.
    pub fn wait_for_turn_stop(&mut self) -> LiveResult {
        use std::{
            sync::Arc,
            task::{Wake, Waker},
            thread,
            time::Instant,
        };

        struct Worker(thread::Thread);
        impl Wake for Worker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let deadline = Instant::now() + native::rpc::CONTROL_TIMEOUT;
        self.register_waker(&Waker::from(Arc::new(Worker(thread::current()))));
        loop {
            self.poll()?;
            if self.connection_closed() {
                return Err("连接已关闭，无法确认本轮已停止".into());
            }
            if !self.turn_running() && self.work_status() != WorkStatus::Settling {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("等待本轮停止超时".into());
            }
            let wake = self
                .next_poll_deadline()
                .map_or(deadline, |at| at.min(deadline));
            thread::park_timeout(wake.saturating_duration_since(Instant::now()));
        }
    }
}

mod acp_session;
mod native_session;
mod pi_session;
