package app.velune.android

import app.velune.bindings.application.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class ProjectFoldersTest {
    @Test
    fun creatingUsesTheSelectedAgentAndTheHostsConfirmedLocationAndRevision() {
        val confirmed = ConfirmedProjectLocation(
            ProjectLocation.Directory(ProjectSite("host", "guest"), "/src", "/mnt/src"), emptyList(),
        )
        val library = ProjectLibrary(17uL, emptyList(), emptyList())
        val id = createDirectoryProject("agent", "/src", "Work") { op ->
            when (op) {
                ProjectLibraryOperation.ConfirmLocation(ProjectLocationInput.Directory("agent", "/src")) ->
                    ProjectLibraryResult.ConfirmedLocation(confirmed)
                ProjectLibraryOperation.Read -> ProjectLibraryResult.Library(library, null)
                ProjectLibraryOperation.Edit(17uL, ProjectLibraryEdit.Create("Work", confirmed, false)) ->
                    ProjectLibraryResult.Library(library, "saved")
                else -> error("unexpected operation: $op")
            }
        }
        assertEquals("saved", id)
    }

    @Test
    fun missingFolderDoesNotCreateAnEmptyProject() {
        assertThrows(IllegalArgumentException::class.java) {
            createDirectoryProject("agent", "/deleted", "Work") {
                assertEquals(ProjectLibraryOperation.ConfirmLocation(ProjectLocationInput.Directory("agent", "/deleted")), it)
                throw IllegalArgumentException("missing")
            }
        }
    }
}
