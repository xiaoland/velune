package app.velune.android

import app.velune.bindings.conversation.EditableMessage
import app.velune.bindings.conversation.TranscriptLive

data class HistoryPagingState(
    val hasOlder: Boolean,
    val loadingOlder: Boolean = false,
    val olderFailure: String? = null,
    val requiresRefresh: Boolean = false,
    val olderCursor: String? = null,
)

data class PayloadRequest(val generation: ULong, val stamp: ULong, val failure: String? = null)

data class TranscriptState(
    val entries: List<TranscriptEntry> = emptyList(),
    val live: TranscriptLive? = null,
    val hasRunningSegment: Boolean = false,
    val latestReadMessageId: String? = null,
    val editable: Map<String, EditableMessage> = emptyMap(),
    val canFork: Boolean = false,
    val failure: String? = null,
    val readPending: Boolean = false,
    val disconnected: Boolean = false,
    val historyPaging: HistoryPagingState? = null,
    val payloadRequests: Map<String, PayloadRequest> = emptyMap(),
    val accessBlock: RemoteAccessBlock? = null,
) {
    internal fun finishPayload(messageId: String, request: PayloadRequest, failure: String?): TranscriptState {
        if (payloadRequests[messageId] !== request) return this
        val remaining = if (failure == null) payloadRequests - messageId
            else payloadRequests + (messageId to request.copy(failure = failure))
        return copy(payloadRequests = remaining)
    }

    internal fun readSucceeded() = copy(failure = null, readPending = false, disconnected = false, accessBlock = null)

    internal fun readFailed(error: Exception, prefix: String? = null): TranscriptState {
        val disconnected = error.isInterruptedRead()
        val block = remoteAccessBlock(error)
        val pending = error.isHistoryReadPending()
        val detail = when {
            disconnected || block != null || pending -> null
            prefix != null -> L10n.text("{0}：{1}", prefix, error.describe())
            else -> error.describe()
        }
        return copy(disconnected = disconnected, accessBlock = block, readPending = pending, failure = detail)
    }
}
