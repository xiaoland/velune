package app.velune.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionWriteFeedbackTest {
    @Test
    fun aRunningRowRejectsADuplicateWriteInsteadOfReplacingItsRetryArguments() {
        val initial = emptyMap<String, SessionWriteFeedback>().beginSessionWrite("row", SessionManagementAction.Rename, "新标题")
        requireNotNull(initial)
        assertTrue(initial.getValue("row").running)

        val duplicate = initial.beginSessionWrite("row", SessionManagementAction.Archive, null)
        assertNull(duplicate)
        assertEquals(SessionManagementAction.Rename, initial.getValue("row").action)
        assertEquals("新标题", initial.getValue("row").value)
    }

    @Test
    fun failureKeepsTheOriginalWriteForInPlaceRetryUntilItSucceeds() {
        val running = emptyMap<String, SessionWriteFeedback>().beginSessionWrite("row", SessionManagementAction.MoveProject, "project-a")
        requireNotNull(running)
        val failed = running.failSessionWrite("row", "设备离线")

        assertEquals(SessionWriteFeedback(SessionManagementAction.MoveProject, "project-a", "设备离线"), failed.getValue("row"))
        val retried = failed.beginSessionWrite("row", SessionManagementAction.MoveProject, "project-a")
        requireNotNull(retried)
        assertTrue(retried.getValue("row").running)
        assertNull(retried.finishSessionWrite("row")["row"])
    }
}
