package app.velune.android

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

internal val jumpToLatestButtonSize = 48.dp
internal val jumpToLatestBottomMargin = 16.dp

internal fun jumpToLatestEndClearance(lastLineHeight: Dp): Dp =
    jumpToLatestButtonSize + jumpToLatestBottomMargin + lastLineHeight

internal fun transcriptEndIsClear(firstVisibleItemIndex: Int, firstVisibleItemScrollOffset: Int, clearancePx: Int): Boolean =
    firstVisibleItemIndex > 0 || firstVisibleItemScrollOffset >= clearancePx

internal data class TranscriptEndVisibility(
    val followLatestEndSlopExceeded: Boolean,
    val jumpToLatestVisible: Boolean,
)

internal fun transcriptEndVisibility(
    firstVisibleItemIndex: Int,
    firstVisibleItemScrollOffset: Int,
    followLatestEndSlopPx: Int,
    jumpToLatestEndClearancePx: Int,
): TranscriptEndVisibility = TranscriptEndVisibility(
    followLatestEndSlopExceeded = firstVisibleItemIndex > 0 || firstVisibleItemScrollOffset > followLatestEndSlopPx,
    jumpToLatestVisible = transcriptEndIsClear(firstVisibleItemIndex, firstVisibleItemScrollOffset, jumpToLatestEndClearancePx),
)
