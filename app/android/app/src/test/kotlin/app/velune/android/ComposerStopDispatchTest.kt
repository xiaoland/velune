package app.velune.android

import app.velune.bindings.application.ComposerStopAction
import app.velune.bindings.application.ComposerStopKind
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ComposerStopDispatchTest {
    @Test
    fun ordinaryStopDispatchesWithoutConfirmation() {
        val requests = mutableListOf<String>()
        var confirmation: ResolvedComposerStop? = null
        val stop = ResolvedComposerStop(ComposerStopAction(ComposerStopKind.STOP, false), "round", true)
        stop.request({ confirmation = it }, { requests.add(it) })
        assertNull(confirmation)
        assertEquals(listOf("round"), requests)
    }

    @Test
    fun forcedEndAndRecoveryStopSendOnlyAfterConfirmationForTheSameAction() {
        for (kind in listOf(ComposerStopKind.FORCE_END, ComposerStopKind.STOP_RECOVERY)) {
            val requests = mutableListOf<String>()
            val stop = ResolvedComposerStop(ComposerStopAction(kind, true), "round", true)
            val displayed = mutableListOf<ResolvedComposerStop>()
            stop.request({ displayed.add(it) }, { requests.add(it) })
            assertEquals(listOf(stop), displayed)
            assertEquals(emptyList<String>(), requests)
            // Dismissing the dialog leaves the request unissued. An outdated dialog cannot send it either.
            stop.confirm(stop.copy(target = "later round"), { requests.add(it) })
            stop.confirm(stop.copy(enabled = false), { requests.add(it) })
            stop.confirm(stop.copy(action = ComposerStopAction(ComposerStopKind.STOP, false)), { requests.add(it) })
            assertEquals(emptyList<String>(), requests)
            stop.confirm(stop, { requests.add(it) })
            assertEquals(listOf("round"), requests)
        }
    }
}
