package app.velune.android

import app.velune.bindings.application.ConversationUsage
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.RuntimeInteraction
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update

data class ConversationState(
    val conversation: ConversationSummary? = null,
    val runState: RunState = RunState.IDLE,
    val stopTarget: String? = null,
    val pendingStop: String? = null,
    val usage: ConversationUsage? = null,
    val interactions: List<RuntimeInteraction> = emptyList(),
    val busy: Boolean = false,
    val loading: Boolean = true,
    val failure: String? = null,
    val outgoing: OutgoingMessage? = null,
    val pendingInput: PendingInput? = null,
    val submittingFollowUp: FollowUpSubmission? = null,
    val submittingTurn: Boolean = false,
    val replyingInteractionId: String? = null,
    val contextRuntimeId: String = "",
    val refreshing: Boolean = false,
    val backgroundTasks: BackgroundTasksState = BackgroundTasksState(),
    val takeoverPending: TakeoverRequest? = null,
    val takeoverFailure: TakeoverFailure? = null,
    val controls: TurnControls = TurnControls(),
    val execution: TurnExecutionState = TurnExecutionState(),
    val composer: ComposerState = ComposerState(),
    val queue: SendQueueState = SendQueueState(),
    val transcript: TranscriptState = TranscriptState(),
    val collaboration: CollaborationState = CollaborationState(),
) {
    internal val pendingOperation: Boolean get() = busy || submittingTurn || pendingStop != null || takeoverPending != null ||
        replyingInteractionId != null || composer.uploadingAttachment || execution.switchingRuntime ||
        queue.changesInProgress.isNotEmpty()

    internal val pendingLabel: String? get() = when {
        pendingStop != null -> L10n.text("等待运行时回执")
        replyingInteractionId != null -> FollowUpSubmission.REPLY.progress
        queue.changesInProgress.isNotEmpty() -> L10n.text("正在更新排队消息…")
        else -> submissionProgress
    }

    val running: Boolean get() = runState == RunState.RUNNING || runState == RunState.STOPPING
    internal val readyForNewTurn: Boolean get() = composer.ready && execution.nextTurn?.canStart == true
    val awaitingTurnUpdate: Boolean get() = running || controls.inputAccess == InputAccess.CHECKING_CONTROL ||
        controls.inputAccess == InputAccess.EDITABLE && !controls.canSend
    val usesCurrentRuntime: Boolean get() = execution.selectedRuntimeId == contextRuntimeId
    val canResumeQueue: Boolean get() = queue.awaitingResume && controls.inputAccess == InputAccess.EDITABLE && controls.acceptsInput && !running && !busy &&
        queue.changesInProgress.isEmpty()
    val isChildConversation: Boolean get() = conversation?.parentConversationId != null
    internal val canEditDraft: Boolean get() = !isChildConversation
}

internal inline fun MutableStateFlow<ConversationState>.updateComposer(change: (ComposerState) -> ComposerState) {
    update { it.copy(composer = change(it.composer)) }
}

internal inline fun MutableStateFlow<ConversationState>.updateExecution(change: (TurnExecutionState) -> TurnExecutionState) {
    update { it.copy(execution = change(it.execution)) }
}

internal inline fun MutableStateFlow<ConversationState>.updateQueue(change: (SendQueueState) -> SendQueueState) {
    update { it.copy(queue = change(it.queue)) }
}

internal inline fun MutableStateFlow<ConversationState>.updateTranscript(change: (TranscriptState) -> TranscriptState) {
    update { it.copy(transcript = change(it.transcript)) }
}
