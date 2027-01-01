package app.velune.android

import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerDraftEntry
import app.velune.bindings.application.ComposerInputContent

data class ComposerState(
    val draft: String = "",
    val attachments: List<ComposerAttachment> = emptyList(),
    val retainedInputs: List<RetainedComposerInput> = emptyList(),
    val drafts: List<ComposerDraftEntry> = emptyList(),
    val followsCodex: Boolean = false,
    val ready: Boolean = false,
    val waitingForHistory: Boolean = false,
    val failure: String? = null,
    val disconnected: Boolean = false,
    val accessBlock: RemoteAccessBlock? = null,
    val uploadingAttachment: Boolean = false,
) {
    val content: ComposerInputContent get() = ComposerInputContent(draft, attachments)
    val hasInput: Boolean get() = draft.isNotBlank() || attachments.isNotEmpty()
    val hasUndeliverableAttachments: Boolean get() = attachments.any { it.deliveryIssue != null }
}
