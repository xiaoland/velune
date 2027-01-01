package app.velune.android

import app.velune.bindings.application.ScheduledTasksOperation
import app.velune.bindings.remote.CredentialEdit
import org.junit.Assert.*
import org.junit.Test

class DeviceRequestPolicyTest {
    @Test
    fun retryDependsOnTheOperationEvenWhenTheTelemetryLabelIsIdentical() {
        assertEquals(BrowserOperation.SEARCH.operation, BrowserOperation.NEXT_PAGE.operation)
        assertEquals(
            setOf(BrowserOperation.SEARCH, BrowserOperation.DIRECTORY, BrowserOperation.LIST),
            BrowserOperation.entries.filter { it.replayable }.toSet(),
        )
        assertEquals("client", SessionList.ACTIVE.viewId("client"))
        assertEquals("client-archive", SessionList.ARCHIVED.viewId("client"))
    }

    @Test
    fun previewsCanRetryButStartingOrChangingATaskCannot() {
        assertTrue(ScheduledTasksOperation.List.isPreviewOrList)
        assertTrue(ScheduledTasksOperation.PreviewImport("dir", "runtime", "UTC").isPreviewOrList)
        assertTrue(ScheduledTasksOperation.PreviewSchedule("rule", "UTC", null).isPreviewOrList)
        assertFalse(ScheduledTasksOperation.RunNow("id", 1uL).isPreviewOrList)
        assertFalse(ScheduledTasksOperation.SetEnabled("id", 1uL, false).isPreviewOrList)
    }

    @Test
    fun removingANewCredentialDoesNotDeleteAnySavedCredential() {
        val saved = RelayAccessDraft(url = " relay ", configured = true)
        assertEquals("relay", saved.edit()?.url)
        assertEquals(CredentialEdit.Keep, saved.edit()?.credential)
        assertEquals(CredentialEdit.Set("new"), saved.copy(token = "new").edit()?.credential)
        assertEquals(CredentialEdit.Remove, saved.copy(remove = true).edit()?.credential)
        assertNull(RelayAccessDraft(remove = true).edit())
    }
}
