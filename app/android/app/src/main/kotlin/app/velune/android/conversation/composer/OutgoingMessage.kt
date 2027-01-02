package app.velune.android

import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerSubmissionStatus
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredImageSource
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.submissionEchoCandidate
import app.velune.bindings.application.submissionEchoMatches
import app.velune.bindings.conversation.MessageIdentityConfirmation
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TranscriptOutlineEntry

data class OutgoingMessage(
    val id: String,
    val content: ComposerInputContent,
    val previousLastRowId: String?,
    val acknowledged: Boolean = false,
    val submittedMessageId: String? = null,
    val previousUserCount: Int? = null,
    /** The call ended without an answer. The message stays in place until its receipt settles. */
    val unconfirmed: Boolean = false,
) {
    internal fun settled(status: ComposerSubmissionStatus): OutgoingMessage? = when (status) {
        ComposerSubmissionStatus.ACCEPTED -> copy(acknowledged = true, unconfirmed = false)
        ComposerSubmissionStatus.NOT_SENT -> null
        else -> this
    }

    val blocks: List<DeliveredBlock> get() = buildList {
        if (content.text.isNotBlank()) add(DeliveredBlock.Text(content.text))
        content.attachments.forEach { file -> add(attachment(file.name)) }
    }

    internal fun reconcile(
        snapshot: DeliveredSnapshot,
        messages: Map<String, DeliveredMessage>,
        justAcknowledged: Boolean,
        echo: SubmissionEcho = CoreSubmissionEcho,
    ): OutgoingMessage? {
        if (snapshot.followUp.queue.any { it.submissionId == id }) return null
        if (!acknowledged) return takeUnless {
            unconfirmed && hasEcho(snapshot.transcriptOutline, snapshot.messageIdentityConfirmations, messages, echo)
        }
        val running = snapshot.runState == RunState.RUNNING || snapshot.runState == RunState.STOPPING
        val outline = snapshot.transcriptOutline
        if (hasEcho(outline, snapshot.messageIdentityConfirmations, messages, echo)) return null
        // Idle and failed snapshots may still end at the pre-send user row. An
        // unchanged read is not evidence that the accepted input has appeared.
        val sameTail = outline.lastOrNull()?.id == previousLastRowId
        return takeIf { justAcknowledged || running || sameTail }
    }

    internal fun hasEcho(
        outline: List<TranscriptOutlineEntry>,
        confirmations: List<MessageIdentityConfirmation>,
        messages: Map<String, DeliveredMessage>,
        echo: SubmissionEcho = CoreSubmissionEcho,
    ): Boolean = echo.matches(
        submittedMessageId,
        previousLastRowId,
        previousUserCount?.toULong(),
        outline,
        confirmations,
        content.text,
        content.attachments.isNotEmpty(),
        messages,
    )

    private fun attachment(name: String): DeliveredBlock = when (name.substringAfterLast('.').lowercase()) {
        "png", "jpg", "jpeg", "gif", "webp" -> DeliveredBlock.Image(null, DeliveredImageSource.Path(name))
        else -> DeliveredBlock.File(name)
    }
}

internal fun interface SubmissionEcho {
    fun matches(
        submittedMessageId: String?,
        previousLastRowId: String?,
        previousUserCount: ULong?,
        outline: List<TranscriptOutlineEntry>,
        confirmations: List<MessageIdentityConfirmation>,
        text: String,
        hasAttachments: Boolean,
        messages: Map<String, DeliveredMessage>,
    ): Boolean
}

internal object CoreSubmissionEcho : SubmissionEcho {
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
        val candidate = submissionEchoCandidate(
            submittedMessageId, previousLastRowId, previousUserCount, outline, confirmations,
        ) ?: return false
        return submissionEchoMatches(candidate, text, hasAttachments, messages[candidate.messageId])
    }
}
