package app.velune.android

import app.velune.bindings.conversation.RuntimeResourceKind
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LibraryRouteTest {
    @Test
    fun backWalksUpOneLevelAtATimeAndFinallyLeavesTheLibrary() {
        val kind = RuntimeResourceKind.SKILLS
        val deepest = LibraryRoute("mac", kind, LibrarySelection.Existing("t1"))
        assertEquals(LibraryRoute("mac", kind), deepest.parent())
        assertEquals(LibraryRoute("mac"), deepest.parent()?.parent())
        assertEquals(LibraryRoute(), deepest.parent()?.parent()?.parent())
        assertNull(LibraryRoute().parent())
    }

    @Test
    fun anAgentImportListClosesBeforeTheDeviceDoes() {
        assertEquals(LibraryRoute("mac"), LibraryRoute("mac", importFor = "claude").parent())
    }

    @Test
    fun aSingleDeviceWithoutAPickerLeavesFromItsCategoryList() {
        assertNull(LibraryRoute(null, null).parent())
        assertEquals(LibraryRoute(), LibraryRoute(null, RuntimeResourceKind.COMMANDS).parent())
    }
}
