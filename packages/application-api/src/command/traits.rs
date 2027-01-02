use super::{Command, DeliveryClass, Response};
use crate::{
    ComposedTurn, ComposerInputOperation, ConversationOrganizationChange, ConversationReference,
    ModelSelection, ScheduledTasksOperation, SendQueueOperation, SnapshotResult,
};

#[derive(Clone, Copy)]
pub struct CommandTraits<'a> {
    pub delivery: DeliveryClass,
    pub route: CommandRoute<'a>,
    pub operation_target: Option<CommandTarget<'a>>,
    pub touch_view: bool,
    pub trace_owner_queue: bool,
    shared_state: SharedState,
    history_invalidation: HistoryInvalidation<'a>,
}

impl<'a> CommandTraits<'a> {
    /// The address of a routed observation, including read-only commands that
    /// do not participate in operation target exclusion.
    pub fn diagnostic_target(self) -> Option<CommandTarget<'a>> {
        self.operation_target.or_else(|| match self.route {
            CommandRoute::ReadHistory(address)
            | CommandRoute::ReadHistoryPage { address, .. }
            | CommandRoute::HistoryWithSourceRefresh(HistoryLookup::Refresh(address))
            | CommandRoute::HistoryWithSourceRefresh(HistoryLookup::Retry(Some(address))) => Some(
                CommandTarget::conversation(address.runtime_id, address.conversation_id),
            ),
            CommandRoute::Live(route) => Some(route.address),
            CommandRoute::RuntimeCatalog(target) => Some(CommandTarget {
                runtime_id: target.runtime_id,
                conversation_id: target.conversation_id,
            }),
            _ => None,
        })
    }
}

#[derive(Clone, Copy)]
pub enum CommandRoute<'a> {
    Owner {
        submission_conversation_id: Option<&'a str>,
    },
    Live(LiveRoute<'a>),
    ListRefresh,
    /// Switches the archived view or searches. Their native reads run on the history worker.
    ViewRead,
    RuntimeCatalog(RuntimeCatalogTarget<'a>),
    CloudflareProvisioning,
    WorkspaceExecution,
    ReadHistory(ConversationAddress<'a>),
    ReadHistoryPage {
        address: ConversationAddress<'a>,
        before: Option<&'a str>,
        retain: bool,
    },
    HistoryWithSourceRefresh(HistoryLookup<'a>),
    Handoff(HandoffRoute<'a>),
}

#[derive(Clone, Copy)]
pub struct RuntimeCatalogTarget<'a> {
    pub runtime_id: &'a str,
    pub conversation_id: Option<&'a str>,
    pub project: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub mode: crate::RuntimeModelReadMode,
}

#[derive(Clone, Copy)]
pub struct ConversationAddress<'a> {
    pub runtime_id: &'a str,
    pub conversation_id: &'a str,
}

#[derive(Clone, Copy)]
pub struct CommandTarget<'a> {
    pub runtime_id: &'a str,
    pub conversation_id: Option<&'a str>,
}

impl<'a> CommandTarget<'a> {
    fn conversation(runtime_id: &'a str, conversation_id: &'a str) -> Self {
        Self {
            runtime_id,
            conversation_id: Some(conversation_id),
        }
    }
}

#[derive(Clone, Copy)]
pub struct LiveRoute<'a> {
    pub start: LiveStart,
    pub kind: ExecutionCommandKind,
    pub address: CommandTarget<'a>,
}

/// The owner decides how to run the command from this route alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStart {
    Direct,
    ReadHistory,
    SupersedeRestartThenReadHistory,
}

impl LiveStart {
    fn sending(turn: &crate::ComposedTurn) -> Self {
        // Attachment resolution can still reject the input. Do not preempt a restart yet.
        if turn.attachments.is_empty() {
            Self::SupersedeRestartThenReadHistory
        } else {
            Self::ReadHistory
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionCommandKind {
    Create,
    Cancel,
    StopBackground,
    Reply,
    Send,
    Resume,
    Steer,
    QueueAdd,
    QueueControl,
    Edit,
    Delete,
    AcpConfig,
}

impl ExecutionCommandKind {
    pub fn is_submission(self) -> bool {
        match self {
            Self::Send | Self::Resume | Self::Steer | Self::QueueAdd | Self::Edit => true,
            Self::Create
            | Self::Cancel
            | Self::StopBackground
            | Self::Reply
            | Self::QueueControl
            | Self::Delete
            | Self::AcpConfig => false,
        }
    }

    pub fn response(self) -> Option<fn(SnapshotResult) -> Response> {
        Some(match self {
            Self::Create => Response::CreateConversation,
            Self::Cancel => Response::Cancel,
            Self::StopBackground => Response::StopSubAgents,
            Self::Reply => Response::ReplyRuntimeInteraction,
            Self::Send => Response::SendTurn,
            Self::Resume => Response::ResumeTurn,
            Self::Steer => Response::SteerTurn,
            Self::QueueAdd | Self::QueueControl => Response::EditSendQueue,
            Self::Edit => Response::EditMessage,
            Self::Delete => Response::DeleteUserMessage,
            Self::AcpConfig => return None,
        })
    }
}

#[derive(Clone, Copy)]
pub enum HistoryLookup<'a> {
    Refresh(ConversationAddress<'a>),
    Retry(Option<ConversationAddress<'a>>),
}

#[derive(Clone, Copy)]
pub enum HandoffRoute<'a> {
    QueueSummary,
    BeginSummary {
        source: ConversationAddress<'a>,
        target_runtime_id: &'a str,
        summary_model: Option<&'a ModelSelection>,
        effort: Option<&'a str>,
    },
    ReadSummary(&'a str),
    CancelSummary(&'a str),
    SendPrepared,
    ReadRequirements {
        source: ConversationAddress<'a>,
        target_runtime_id: &'a str,
        request_id: Option<&'a str>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SharedState {
    Unchanged,
    AdvancesRevision,
    RequiresRevision,
}

#[derive(Clone, Copy)]
enum HistoryInvalidation<'a> {
    None,
    Conversation(&'a str),
    Conversations(&'a [ConversationReference]),
}

impl<'a> CommandTraits<'a> {
    const OBSERVATION: Self = Self {
        delivery: DeliveryClass::Observation,
        route: CommandRoute::Owner {
            submission_conversation_id: None,
        },
        operation_target: None,
        touch_view: true,
        trace_owner_queue: false,
        shared_state: SharedState::Unchanged,
        history_invalidation: HistoryInvalidation::None,
    };
    const EFFECT: Self = Self {
        delivery: DeliveryClass::Effect,
        ..Self::OBSERVATION
    };
    const MUTATION: Self = Self {
        shared_state: SharedState::AdvancesRevision,
        ..Self::EFFECT
    };
    const REVISION_CHECKED: Self = Self {
        shared_state: SharedState::RequiresRevision,
        ..Self::EFFECT
    };

    pub fn requires_revision(self) -> bool {
        self.shared_state == SharedState::RequiresRevision
    }

    pub fn changes_shared_state(self) -> bool {
        self.shared_state != SharedState::Unchanged
    }

    pub fn affects_history(self, ids: &[String]) -> bool {
        match self.history_invalidation {
            HistoryInvalidation::None => false,
            HistoryInvalidation::Conversation(id) => ids.iter().any(|candidate| candidate == id),
            HistoryInvalidation::Conversations(references) => references
                .iter()
                .any(|reference| ids.contains(&reference.conversation_id)),
        }
    }

    fn live(
        self,
        kind: ExecutionCommandKind,
        address: CommandTarget<'a>,
        start: LiveStart,
    ) -> Self {
        Self {
            route: CommandRoute::Live(LiveRoute {
                kind,
                address,
                start,
            }),
            ..self
        }
    }
}

impl Command {
    pub fn background_timeout(&self) -> Option<std::time::Duration> {
        use std::time::Duration;
        match self {
            Self::DeployCloudflareSandbox { .. } => Some(crate::CLOUDFLARE_DEPLOY_TIMEOUT),
            Self::AttachWorkspaceProjection {
                provision: Some(crate::WorkspaceProvisionRequest::GitClone { .. }),
                ..
            } => Some(Duration::from_secs(60)),
            Self::AttachWorkspaceProjection { .. } | Self::DetachWorkspaceProjection { .. } => {
                Some(Duration::from_secs(15))
            }
            Self::RunRuntimeCommand { request } => Some(request.timeout()),
            Self::CreateConversationWithTurn { .. } => Some(Duration::from_secs(30)),
            Self::ReadWorkingBranch { .. } => Some(Duration::from_secs(2)),
            Self::IdentifyAgentRuntime { .. }
            | Self::ProbeAgentRuntime { .. }
            | Self::ProbeAgentRuntimeDraft { .. }
            | Self::ListAgentRuntimes
            | Self::ReadAgentRuntime { .. } => Some(Duration::from_secs(10)),
            Self::DiscoverRuntimes { .. } | Self::ListRuntimeWorkspaces { .. } => {
                Some(Duration::from_secs(15))
            }
            Self::ReadAttachment { .. } | Self::ReadTranscriptFile { .. } => {
                Some(Duration::from_secs(30))
            }
            Self::ReadWorkingChanges { .. }
            | Self::ReadFileDiff { .. }
            | Self::CompleteAgentFiles { .. } => Some(Duration::from_secs(4)),
            _ => None,
        }
    }

    pub fn traits(&self) -> CommandTraits<'_> {
        use super::borrowed::Group;
        match self.group() {
            Group::Composer(command) => command.traits(),
            Group::Lifecycle(command) => command.traits(),
            Group::Resources(command) => command.traits(),
            Group::Analytics(command) => command.traits(),
            Group::Discovery(command) => command.traits(),
            Group::Preferences(command) => command.traits(),
            Group::Browser(command) => command.traits(),
            Group::Runtimes(command) => command.traits(),
            Group::Conversations(command) => command.traits(),
            Group::Turns(command) => command.traits(),
            Group::Activity(command) => command.traits(),
            Group::Providers(command) => command.traits(),
            Group::Authentication(command) => command.traits(),
            Group::Files(command) => command.traits(),
            Group::Reports(command) => command.traits(),
            Group::Workspaces(command) => command.traits(),
            Group::Observation(command) => command.traits(),
        }
    }
}

mod policy;

impl Command {
    pub fn composed_turn_mut(&mut self) -> Option<&mut ComposedTurn> {
        match self {
            Self::SendTurn { turn, .. }
            | Self::CreateConversationWithTurn {
                first_turn: crate::FirstTurn { turn, .. },
                ..
            }
            | Self::QueueHandoffSummary { turn, .. }
            | Self::SendPreparedHandoff { turn, .. }
            | Self::SendCurrentTurn { turn, .. }
            | Self::SteerTurn { turn, .. }
            | Self::EditMessage { turn, .. }
            | Self::SendSideChat { turn, .. }
            | Self::EditSendQueue {
                operation:
                    SendQueueOperation::Add { turn, .. } | SendQueueOperation::Replace { turn, .. },
                ..
            } => Some(turn),
            _ => None,
        }
    }
    pub fn delivery_class(&self) -> DeliveryClass {
        self.traits().delivery
    }

    pub fn requires_revision(&self) -> bool {
        self.traits().requires_revision()
    }

    pub fn changes_shared_state(&self) -> bool {
        self.traits().changes_shared_state()
    }
}
