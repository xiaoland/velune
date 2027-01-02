package app.velune.android

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow

internal data class VisibleTranscriptRow(val key: String, val offset: Int, val size: Int)

// Never turn the result of a passive reflow into the reader's next choice.
// A temporarily shortened answer may leave the viewport entirely. Keep the
// original keys and coordinates (not message contents) until the reader moves.
internal class TranscriptReadingPosition {
    private var anchors: List<VisibleTranscriptRow> = emptyList()

    val primaryKey: String? get() = anchors.firstOrNull()?.key

    fun reset() { anchors = emptyList() }

    fun resolve(
        visible: List<VisibleTranscriptRow>,
        viewportStart: Int,
        viewportEnd: Int,
        rows: List<TranscriptRow>,
        leading: Int,
    ): Pair<Int, Int>? {
        if (anchors.isEmpty()) {
            anchors = visible.sortedByDescending {
                minOf(it.offset + it.size, viewportEnd) - maxOf(it.offset, viewportStart)
            }
        }
        for (item in anchors) {
            val index = rows.indexOfFirst { it.key == item.key }
            if (index < 0) continue
            // In a reverse list the next older row starts at this row's upper
            // edge. Pin that boundary without needing the answer's new height.
            return if (index < rows.lastIndex) index + leading + 1 to -(item.offset + item.size)
            else index + leading to -item.offset
        }
        return null
    }
}

private class DisplayedTranscript {
    var entries: List<TranscriptEntry>? = null
    var rows: List<TranscriptRow>? = null
    val position = TranscriptReadingPosition()
    var awaitingLayout = false
    var placedKey: Any? = null
    var placedOffset = 0
}

@Composable
internal fun PreserveReadingPosition(
    list: LazyListState,
    entries: List<TranscriptEntry>,
    rows: List<TranscriptRow>,
    leading: Int,
    reading: Boolean,
) {
    val displayed = remember(list) { DisplayedTranscript() }
    // A drag need not recompose the screen. An instant jump can even start
    // and finish in one frame. Remember where our own remeasure landed, and
    // release the anchor when the list moves independently of that remeasure.
    LaunchedEffect(list) {
        snapshotFlow { if (list.isScrollInProgress) null else list.layoutInfo }.collect { layout ->
            val first = layout?.visibleItemsInfo?.firstOrNull()
            if (first == null || !displayed.awaitingLayout &&
                (first.key != displayed.placedKey || first.offset != displayed.placedOffset)
            ) displayed.position.reset()
            displayed.awaitingLayout = false
            displayed.placedKey = first?.key
            displayed.placedOffset = first?.offset ?: 0
        }
    }
    SideEffect {
        val previous = displayed.rows
        val replaced = displayed.entries !== entries
        displayed.entries = entries
        displayed.rows = rows
        if (!reading || list.isScrollInProgress || (!replaced && previous !== rows)) {
            displayed.position.reset()
            return@SideEffect
        }
        if (previous == null || previous === rows) return@SideEffect
        val layout = list.layoutInfo
        val visible = layout.visibleItemsInfo
        // An answer can grow back entirely outside the intermediate viewport.
        // Looking only at the rows visible now would miss that restoration.
        val primary = displayed.position.primaryKey
        val stillVisible = primary == null || visible.any { it.key == primary }
        if (stillVisible && visible.all { item ->
                val row = rows.getOrNull(item.index - leading)
                row?.key == item.key && row == previous.getOrNull(item.index - leading)
            }) return@SideEffect
        val target = displayed.position.resolve(
            visible.mapNotNull { item ->
                (item.key as? String)?.let { VisibleTranscriptRow(it, item.offset, item.size) }
            },
            layout.viewportStartOffset, layout.viewportEndOffset, rows, leading,
        ) ?: return@SideEffect
        displayed.awaitingLayout = true
        list.requestScrollToItem(target.first, target.second)
    }
}
