package app.velune.android

import app.velune.bindings.application.resolveComposerStop
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerSubmissionStatus
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.InputAccess

enum class FollowUpSubmission(private val label: String) {
    RESUME("正在继续"), QUEUE("正在排队"), STEER("正在插入本轮"), RESUME_QUEUE("正在恢复队列"), REPLY("正在提交答复");

    val progress: String get() = L10n.text(label)
}

// An intent is visible immediately, even while an earlier command is flushing its draft.
// Only a host snapshot can add a real queue item or a message to the running turn.
data class PendingInput(val action: FollowUpSubmission, val content: ComposerInputContent)

internal fun ConversationState.beginTurnSubmission(
    message: OutgoingMessage?,
    followUp: FollowUpSubmission? = null,
): ConversationState {
    val pending = when (followUp) {
        FollowUpSubmission.QUEUE, FollowUpSubmission.STEER -> PendingInput(followUp, composer.content)
        else -> null
    }
    return copy(
        submittingTurn = true,
        outgoing = message ?: outgoing,
        pendingInput = pending,
        composer = if (message == null && pending == null) composer else composer.copy(
            draft = "", attachments = emptyList(), followsCodex = false,
        ),
    )
}

// A turn can already be staged while an earlier command still holds the intent queue.
// Only the turn itself may retire its progress. Accepted messages await their native echo.
internal fun ConversationState.finishAction(turnSubmission: Boolean) = copy(
    busy = false,
    submittingFollowUp = null,
    submittingTurn = submittingTurn && !turnSubmission,
    pendingInput = pendingInput.takeUnless { turnSubmission },
    outgoing = outgoing?.takeIf { !turnSubmission || it.acknowledged || it.unconfirmed },
)

// Without a conversation the new-session setup must come back, so only the failure is shown there.
internal fun ConversationState.markOutgoingUnconfirmed(id: String) = copy(
    outgoing = outgoing?.let { if (it.id == id && conversation != null) it.copy(unconfirmed = true) else it },
)

internal fun ConversationState.settleOutgoing(id: String, status: ComposerSubmissionStatus) = copy(
    outgoing = outgoing?.let { if (it.id == id && it.unconfirmed) it.settled(status) else it },
)

internal enum class SubmitAction { SEND, RESUME, QUEUE }

internal val ConversationState.inputReady: Boolean
    get() = controls.acceptsInput && canEditDraft && !loading && !composer.waitingForHistory &&
        !submittingTurn && takeoverPending == null && composer.ready && composer.failure == null &&
        !execution.switchingRuntime && !composer.uploadingAttachment && !composer.hasUndeliverableAttachments && !queue.withdrawSyncing

// The runtime can accept a queue entry or a cancellation before the turn starts.
internal fun ConversationState.submitAction(recovering: Boolean, hasDraft: Boolean = composer.hasInput): SubmitAction? = when {
    !controls.acceptsInput || !canEditDraft || runState == RunState.STOPPING && controls.inputAccess != InputAccess.EXTERNAL_QUEUE -> null
    controls.canQueue -> SubmitAction.QUEUE.takeIf { hasDraft }
    running || recovering || controls.canCancel || controls.isCompacting -> null
    !hasDraft && controls.canResume && controls.canSend && usesCurrentRuntime -> SubmitAction.RESUME
    else -> SubmitAction.SEND
}

// The core offers insertion only alongside queueing. The selected runtime
// must still be the current one, and the primary button must be actionable.
internal fun ConversationState.offersInsertion(primary: SubmitAction, enabled: Boolean): Boolean =
    primary == SubmitAction.QUEUE && enabled && controls.canSteer && usesCurrentRuntime

internal fun ConversationState.stopAction(recovering: Boolean, connected: Boolean): ResolvedComposerStop? {
    val target = stopTarget ?: return null
    val action = resolveComposerStop(
        controls.canCancel, runState == RunState.STOPPING, recovering,
        queue.preparation?.isDispatching == true, queue.preparation?.isPreparing == true || controls.isCompacting,
    ) ?: return null
    return ResolvedComposerStop(action, target, connected && pendingStop != target)
}

internal val ConversationState.canSubmitNextTurn: Boolean
    get() = inputReady && (controls.inputAccess == InputAccess.EXTERNAL_QUEUE || execution.nextTurn?.canStart == true)

internal val ConversationState.submissionProgress: String?
    get() = when {
        pendingInput != null -> pendingInput.action.progress
        outgoing?.acknowledged == false && !outgoing.unconfirmed -> L10n.text("正在发送")
        submittingFollowUp == FollowUpSubmission.REPLY -> null
        else -> submittingFollowUp?.progress
    }
