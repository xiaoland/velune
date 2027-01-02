package app.velune.android

import app.velune.bindings.application.ComposerDraftEntry
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.RuntimeInteractionReply

internal class ConversationActions(
    val back: () -> Unit,
    val openProblems: (() -> Unit)?,
    val composer: ComposerActions,
    val execution: ExecutionSettingsChoices,
    val history: TranscriptActions,
    val background: BackgroundTaskActions,
    val collaboration: CollaborationActions,
)

internal class ComposerActions(
    val editDraft: (String) -> Unit,
    val recoverInput: (ComposerDraftEntry) -> Boolean,
    val addAttachments: (List<suspend () -> ComposerFileUpload>) -> Unit,
    val removeAttachment: (String) -> Unit,
    val turns: TurnActions,
    val delivery: QueueDeliveryActions,
    val focusRequested: Boolean = false,
    val focusHandled: () -> Unit = {},
)

internal class TurnActions(
    val send: (String) -> Unit,
    val queue: (String) -> Unit,
    val steer: (String) -> Unit,
    val resumeTurn: () -> Unit,
    val stop: (target: String) -> Unit,
    val reply: (interactionId: String, RuntimeInteractionReply) -> Unit,
    val compact: () -> Unit,
    val setConversationHandoff: (release: Boolean) -> Unit,
    val takeover: (TakeoverRequest) -> Unit = {},
)

internal class QueueDeliveryActions(
    val resumeQueue: () -> Unit,
    val resolveQueuedDelivery: (QueuedMessage, Boolean) -> Unit,
    val queueActions: QueueActions,
)

internal class TranscriptActions(
    val load: (messageId: String) -> Unit,
    val refresh: () -> Unit,
    val loadOlderHistory: () -> Unit,
    val retryConnection: () -> Unit,
    val historyEdit: HistoryEditActions,
    val forkConversation: (userMessageId: String, complete: (Boolean) -> Unit) -> Unit,
    val chatAttachments: ChatAttachmentActions?,
    val dismissFailure: (String) -> Unit = {},
)

internal class BackgroundTaskActions(
    val refreshBackgroundTasks: (manual: Boolean) -> Unit,
    val loadBackgroundTaskOutput: (String) -> Unit,
    val stopBackgroundTask: (String) -> Unit,
)

internal class CollaborationActions(
    val stopSubAgents: () -> Unit,
    val findLinkedConversation: suspend (String) -> ConversationTarget.Existing,
    val openConversation: (ConversationTarget.Existing) -> Unit,
)
