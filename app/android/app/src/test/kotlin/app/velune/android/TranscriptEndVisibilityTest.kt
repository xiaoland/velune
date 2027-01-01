package app.velune.android

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TranscriptEndVisibilityTest {
    @Test
    fun jumpClearanceCoversTheFloatingButtonAndFinalLine() {
        assertEquals(88f, jumpToLatestEndClearance(lastLineHeight = 24.dp).value, 0.001f)
        assertEquals(100f, jumpToLatestEndClearance(lastLineHeight = 36.dp).value, 0.001f)
    }

    @Test
    fun longLatestMessageRevealsJumpAfterItsEndClearsTheButtonZone() {
        val clearancePx = 64
        assertFalse(transcriptEndIsClear(firstVisibleItemIndex = 0, firstVisibleItemScrollOffset = 0, clearancePx))
        assertFalse(transcriptEndIsClear(firstVisibleItemIndex = 0, firstVisibleItemScrollOffset = clearancePx - 1, clearancePx))
        assertTrue(transcriptEndIsClear(firstVisibleItemIndex = 0, firstVisibleItemScrollOffset = clearancePx, clearancePx))
    }

    @Test
    fun fortyDpEndOffsetKeepsFollowingLatestWithoutShowingJump() {
        // At 420dpi this is about 40dp: beyond the 8dp follow slop, but below the 88dp jump clearance.
        val end = transcriptEndVisibility(
            firstVisibleItemIndex = 0,
            firstVisibleItemScrollOffset = 105,
            followLatestEndSlopPx = 21,
            jumpToLatestEndClearancePx = 231,
        )
        assertTrue(end.followLatestEndSlopExceeded)
        assertFalse(end.jumpToLatestVisible)
    }

    @Test
    fun jumpClearanceAlsoStopsFollowingLatest() {
        val end = transcriptEndVisibility(
            firstVisibleItemIndex = 0,
            firstVisibleItemScrollOffset = 231,
            followLatestEndSlopPx = 21,
            jumpToLatestEndClearancePx = 231,
        )
        assertTrue(end.followLatestEndSlopExceeded)
        assertTrue(end.jumpToLatestVisible)
    }

    @Test
    fun jumpIsAvailableAfterTheLatestRowLeavesEvenWithoutExtraOffset() {
        assertTrue(transcriptEndIsClear(firstVisibleItemIndex = 1, firstVisibleItemScrollOffset = 0, clearancePx = 64))
    }
}
