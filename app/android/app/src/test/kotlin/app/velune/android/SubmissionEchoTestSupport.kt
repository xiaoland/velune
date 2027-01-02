package app.velune.android

import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.MessageIdentityConfirmation
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.TranscriptOutlineEntry

internal object FakeSubmissionEcho : SubmissionEcho {
    override fun matches(
        submittedMessageId: String?,
        previousLastRowId: String?,
        previousUserCount: ULong?,
        outline: List<TranscriptOutlineEntry>,
        confirmations: List<MessageIdentityConfirmation>,
        text: String,
        hasAttachments: Boolean,
        messages: Map<String, DeliveredMessage>,
    ): Boolean {
        val candidate: String
        val confirmed: Boolean
        if (submittedMessageId != null) {
            candidate = confirmedMessageId(submittedMessageId, confirmations)
            if (outline.none { it.messageId == candidate }) return false
            confirmed = true
        } else {
            val index = when {
                previousLastRowId == null -> 0
                else -> {
                    val position = outline.indexOfFirst { it.id == previousLastRowId }
                    if (position >= 0) {
                        position + 1
                    } else if (previousUserCount != null && previousUserCount + 1uL == outline.size.toULong()) {
                        outline.size - 1
                    } else {
                        return false
                    }
                }
            }
            candidate = outline.getOrNull(index)?.messageId ?: return false
            confirmed = false
        }
        if (confirmed) return true
        if (hasAttachments) return false
        val message = messages[candidate] ?: return false
        if (message.id != candidate || message.role != MessageRole.USER) return false
        val parts = mutableListOf<String>()
        message.blocks.forEach { block ->
            when (block) {
                is DeliveredBlock.Text -> parts += block.text
                else -> return false
            }
        }
        return parts.joinToString("\n\n").trim() == text.trim()
    }

    private fun confirmedMessageId(id: String, confirmations: List<MessageIdentityConfirmation>): String {
        var current = id
        repeat(confirmations.size) {
            val next = confirmations.firstOrNull { it.previousId == current } ?: return current
            if (next.currentId == current) return current
            current = next.currentId
        }
        return if (confirmations.any { it.previousId == current && it.currentId != current }) id else current
    }
}
