#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkStatus {
    Untracked,
    Active,
    Settling,
    Settled,
}

impl WorkStatus {
    pub fn is_pending(self) -> bool {
        matches!(self, Self::Active | Self::Settling)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundTask {
    pub parent_conversation_id: Option<String>,
    pub conversation_id: Option<String>,
    pub state: BackgroundState,
    pub kind: BackgroundWorkKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundWorkKind {
    Task,
    Subagent,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundState {
    Running,
    AwaitingApproval,
    AwaitingInput,
    Stopping,
}

impl BackgroundState {
    pub fn is_waiting(self) -> bool {
        matches!(self, Self::AwaitingApproval | Self::AwaitingInput)
    }
}
