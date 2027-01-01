package app.velune.android

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.velune.bindings.BindingException
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.Failure
import app.velune.bindings.conversation.ConversationSummary
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.first

internal fun displayedReadReference(
    summary: ConversationSummary?,
    browsingHistory: Boolean,
    listedUnread: Boolean,
): ConversationReference? {
    if (summary == null || summary.parentConversationId != null) return null
    val unread = summary.nativeReadState?.unread ?: (!browsingHistory && listedUnread && summary.updatedAtUnixMs != null)
    return summary.browserReference(observed = true).takeIf { unread }
}

internal data class DisplayedRowFrame(val key: Any, val offset: Int, val size: Int)

internal fun displayedEndVisible(
    frames: List<DisplayedRowFrame>,
    rowKeys: Set<String>,
    viewportStart: Int,
    viewportEnd: Int,
    reverseLayout: Boolean,
): Boolean = frames.any { frame ->
    val viewportHeight = viewportEnd - viewportStart
    val end = if (reverseLayout) viewportEnd - frame.offset else frame.offset + frame.size - viewportStart
    frame.key in rowKeys && frame.size > 0 && end >= 0 && end <= viewportHeight
}

internal class DisplayedConversationRead {
    private var acknowledged: ConversationReference? = null

    suspend fun acknowledge(
        reference: ConversationReference,
        visible: Boolean,
        write: suspend (ConversationReference) -> Failure?,
    ) {
        if (!visible || reference == acknowledged) return
        val code = try {
            val failure = write(reference)
            if (failure == null) {
                acknowledged = reference
                return
            }
            failure.code
        } catch (error: CancellationException) {
            throw error
        } catch (error: BindingException.Diagnostic) {
            error.code
        } catch (_: Exception) {
            return
        }
        if (code == "displayed_activity_conflict" || code == "read_state_conflict" || code == "runtime_operation_indeterminate") {
            acknowledged = reference
        }
    }
}

internal fun displayedReadRows(rows: List<TranscriptRow>, latestMessageId: String?, native: Boolean): Set<String> {
    val mainRow = rows.filterIsInstance<TranscriptRow.Message>().firstOrNull { it.value.message.id == latestMessageId }
    val key = mainRow?.key ?: rows.firstOrNull { row ->
        when (row) {
            is TranscriptRow.WorkStep -> row.message.id == latestMessageId
            is TranscriptRow.ToolGroup -> !row.open && row.group.calls.any { it.messageId == latestMessageId }
            is TranscriptRow.WorkHeader -> !row.open && row.value.members.any { it.id == latestMessageId }
            is TranscriptRow.Message -> false
        }
    }?.key
    return key?.let { setOf(it) }.orEmpty()
}

@Composable
internal fun AcknowledgeDisplayedTranscript(
    list: LazyListState,
    rows: List<TranscriptRow>,
    reference: ConversationReference?,
    latestMessageId: String?,
    interrupted: Boolean,
    write: (suspend (ConversationReference) -> Failure?)?,
) {
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateFlow.collectAsState()
    val currentWrite by rememberUpdatedState(write)
    val acknowledged = remember { DisplayedConversationRead() }
    val resumed = lifecycle.isAtLeast(Lifecycle.State.RESUMED)
    val native = reference?.nativeReadState != null
    val rowKeys = remember(rows, latestMessageId, native) { displayedReadRows(rows, latestMessageId, native) }
    fun bodyVisible(): Boolean = list.layoutInfo.run {
        displayedEndVisible(
            visibleItemsInfo.map { DisplayedRowFrame(it.key, it.offset, it.size) },
            rowKeys,
            viewportStartOffset,
            viewportEndOffset,
            reverseLayout,
        )
    }
    LaunchedEffect(list, rowKeys, reference, resumed, interrupted) {
        val operation = currentWrite ?: return@LaunchedEffect
        if (reference == null || !resumed || interrupted || rowKeys.isEmpty()) return@LaunchedEffect
        do {
            snapshotFlow { bodyVisible() }.first { it }
            withFrameNanos {}
            withFrameNanos {}
        } while (!bodyVisible())
        acknowledged.acknowledge(reference, visible = true, operation)
    }
}
