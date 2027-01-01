package app.velune.android

import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredImageSource
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.conversation.MessageIdentityConfirmation
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TranscriptOutlineEntry

data class OutgoingMessage(
    val id: String,
    val content: ComposerInputContent,
    val previousLastRowId: String?,
    val acknowledged: Boolean = false,
    val submittedMessageId: String? = null,
    val previousUserCount: Int? = null,
) {
    val blocks: List<DeliveredBlock> get() = buildList {
        if (content.text.isNotBlank()) add(DeliveredBlock.Text(content.text))
        content.attachments.forEach { file -> add(attachment(file.name)) }
    }

    internal fun reconcile(
        snapshot: DeliveredSnapshot,
        messages: Map<String, DeliveredMessage>,
        justAcknowledged: Boolean,
    ): OutgoingMessage? {
        if (snapshot.followUp.queue.any { it.submissionId == id }) return null
        if (!acknowledged) return this
        val running = snapshot.runState == RunState.RUNNING || snapshot.runState == RunState.STOPPING
        return takeUnless {
            hasEcho(snapshot.transcriptOutline, snapshot.messageIdentityConfirmations, messages) || (!justAcknowledged && !running)
        }
    }

    internal fun hasEcho(
        outline: List<TranscriptOutlineEntry>,
        confirmations: List<MessageIdentityConfirmation>,
        messages: Map<String, DeliveredMessage>,
    ): Boolean {
        if (submittedMessageId != null) {
            val current = confirmations.firstOrNull { it.previousId == submittedMessageId }
                ?.currentId ?: submittedMessageId
            if (outline.any { it.messageId == current }) return true
            if (current != submittedMessageId) return false
        }
        val anchor = previousLastRowId?.let { id -> outline.indexOfFirst { it.id == id } }
        val index = when {
            // 只读历史接续为活会话时，原有行可能全部换了 ID。只核对恰好多出的一条。
            anchor == -1 && previousUserCount == outline.lastIndex -> outline.lastIndex
            submittedMessageId != null || anchor == -1 -> return false
            anchor == null -> 0
            else -> anchor + 1
        }
        val next = outline.getOrNull(index)?.let { messages[it.messageId] } ?: return false
        return next.role == MessageRole.USER && next.blocks.none { it is DeliveredBlock.AgentSender } &&
            next.editableText().trim() == content.text &&
            next.blocks.mapNotNull(::attachmentIdentity).sorted() == blocks.mapNotNull(::attachmentIdentity).sorted()
    }

    private fun attachment(name: String): DeliveredBlock = when (name.substringAfterLast('.').lowercase()) {
        "png", "jpg", "jpeg", "gif", "webp" -> DeliveredBlock.Image(null, DeliveredImageSource.Path(name))
        else -> DeliveredBlock.File(name)
    }

    private fun attachmentIdentity(block: DeliveredBlock): String? = when (block) {
        is DeliveredBlock.File -> "file:${lastPathComponent(block.path)}"
        is DeliveredBlock.Image -> "image"
        else -> null
    }
}
