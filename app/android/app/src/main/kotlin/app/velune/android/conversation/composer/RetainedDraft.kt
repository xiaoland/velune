package app.velune.android

import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerDraftEntry

data class RetainedComposerInput(
    val content: ComposerInputContent,
    val outcomeUnknown: Boolean = false,
    val inputId: String = java.util.UUID.randomUUID().toString(),
    val uploaded: Boolean = false,
)

data class QueueWithdrawal(val sequence: Long, val retainedPreviousInput: Boolean)

internal fun ConversationState.installWithdrawnDraft(input: ComposerInputContent, drafts: List<ComposerDraftEntry>): ConversationState {
    val previous = composer.content
    val retain = previous != input && (previous.text.isNotBlank() || previous.attachments.isNotEmpty())
    return copy(
        composer = composer.copy(
            draft = input.text,
            attachments = input.attachments,
            drafts = drafts,
            followsCodex = false,
        ),
        queue = queue.copy(
            withdrawSyncing = false,
            withdrawal = QueueWithdrawal((queue.withdrawal?.sequence ?: 0L) + 1L, retain),
        ),
    )
}

internal fun ComposerInputContent.appendRecovered(other: ComposerInputContent): ComposerInputContent {
    val combined = when {
        text.isEmpty() -> other.text
        other.text.isEmpty() || other.text == text -> text
        else -> text.trimEnd('\n') + "\n\n" + other.text.trimStart('\n')
    }
    return ComposerInputContent(combined, (attachments + other.attachments).distinctBy { it.id })
}

internal val ConversationState.canUseRetainedDraft: Boolean
    get() = canEditDraft && !composer.waitingForHistory && !busy && !composer.uploadingAttachment

internal enum class DeliveryFailure { NOT_SENT, UNKNOWN }

internal fun ConversationState.recoverFailedDelivery(
    submitted: ComposerInputContent,
    failure: DeliveryFailure,
): ConversationState {
    val next = if (failure == DeliveryFailure.NOT_SENT) {
        val combined = composer.content.appendRecovered(submitted)
        composer.copy(draft = combined.text, attachments = combined.attachments)
    } else {
        composer.copy(retainedInputs = composer.retainedInputs + RetainedComposerInput(submitted, outcomeUnknown = true))
    }
    return copy(outgoing = outgoing.takeIf { pendingInput != null }, pendingInput = null, composer = next)
}
