package app.velune.android

import org.junit.Assert.assertEquals
import org.junit.Test

class ActionFeedbackTest {
    @Test
    fun aFastManualActionStaysVisibleForTheMinimumWithoutExtendingSlowActions() {
        assertEquals(600L, actionFeedbackRemaining(1_000, 1_000))
        assertEquals(250L, actionFeedbackRemaining(1_000, 1_350))
        assertEquals(0L, actionFeedbackRemaining(1_000, 1_600))
        assertEquals(0L, actionFeedbackRemaining(1_000, 2_500))
    }
}
