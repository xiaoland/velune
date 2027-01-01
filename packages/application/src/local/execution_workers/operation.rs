use super::ExecutionCommandKind;

/// A command can span several operations. Only its own operations may reuse its ticket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::local) enum LiveOperation {
    NativeCreate,
    Cancel,
    StopChild,
    StopBackground,
    Reply,
    Steer,
    CohubQueueControl,
    StopForEdit,
    NativeEdit,
    RebuildEdit,
    TranslateEdit,
    ForkEdit,
    Delete,
    Handoff,
    ClaudeRelaunch,
}

impl LiveOperation {
    pub(super) fn command(self) -> ExecutionCommandKind {
        match self {
            Self::NativeCreate => ExecutionCommandKind::Create,
            Self::Cancel | Self::StopChild => ExecutionCommandKind::Cancel,
            Self::StopBackground => ExecutionCommandKind::StopBackground,
            Self::Reply => ExecutionCommandKind::Reply,
            Self::Steer => ExecutionCommandKind::Steer,
            Self::CohubQueueControl => ExecutionCommandKind::QueueControl,
            Self::StopForEdit
            | Self::NativeEdit
            | Self::RebuildEdit
            | Self::TranslateEdit
            | Self::ForkEdit => ExecutionCommandKind::Edit,
            Self::Delete => ExecutionCommandKind::Delete,
            Self::Handoff | Self::ClaudeRelaunch => ExecutionCommandKind::Send,
        }
    }

    pub(super) fn can_start_from_history(self) -> bool {
        matches!(
            self,
            Self::Handoff | Self::RebuildEdit | Self::TranslateEdit | Self::ForkEdit
        )
    }

    pub(super) fn diagnostic_name(self) -> &'static str {
        match self {
            Self::NativeCreate => "native_create",
            Self::Cancel => "cancel",
            Self::StopChild => "stop_child",
            Self::StopBackground => "stop_background",
            Self::Reply => "reply",
            Self::Steer => "steer",
            Self::CohubQueueControl => "cohub_queue_control",
            Self::StopForEdit => "stop_for_edit",
            Self::NativeEdit => "checked_native_edit",
            Self::RebuildEdit => "checked_rebuilt_edit",
            Self::TranslateEdit => "checked_translated_edit",
            Self::ForkEdit => "checked_fork_edit",
            Self::Delete => "checked_delete",
            Self::Handoff => "checked_handoff",
            Self::ClaudeRelaunch => "claude_relaunch",
        }
    }
}
