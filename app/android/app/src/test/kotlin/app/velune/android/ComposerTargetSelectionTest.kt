package app.velune.android

import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerTarget
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ModelSelection
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertNull
import org.junit.Test

class ComposerTargetSelectionTest {
    private val retired = TurnChoice(ModelSelection.Native(null, "old"), "medium", "read_only")

    @Test
    fun aManualSelectionRemainsExplicitAfterSavingAndDoesNotAffectOtherOwners() = runBlocking {
        val selection = ComposerTargetSelection()
        selection.chooseTurn("owner", "codex", retired, pickedModel = true)
        assertFalse(selection.mayReusePreference("owner", "codex"))
        assertFalse(selection.mayReusePreference("other", "codex"))
        selection.save { _, choices -> ComposerTarget(ComposerContextKey.NewConversation, 1uL, choices) }
        assertFalse(selection.mayReusePreference("owner", "codex"))
        assertTrue(selection.mayReusePreference("other", "codex"))
        assertTrue(selection.mayReusePreference("owner", "second"))
        // These edited records are already normalized. The desktop JVM has no Android native library.
        val restored = ComposerTargetSelection { value -> value.also { assertTrue(it.choiceEdited) } }
        restored.restore(selection.snapshot())
        assertFalse(restored.mayReusePreference("owner", "codex"))
        val remote = ComposerTargetSelection().apply {
            chooseTurn("owner", "codex", TurnChoice(model = ModelSelection.Native(null, "other")))
        }
        assertTrue(restored.observe(ComposerTarget(ComposerContextKey.NewConversation, 3uL, remote.choices)))
        assertTrue(restored.mayReusePreference("owner", "codex"))
        assertFalse(restored.observe(ComposerTarget(ComposerContextKey.NewConversation, 2uL, selection.choices)))
        assertEquals(remote.choices, restored.choices)
    }

    @Test
    fun seeingAnotherDevicesEditDoesNotAuthorizeOverwritingIt() = runBlocking {
        val context = ComposerContextKey.NewConversation
        val local = ComposerTargetSelection { it }
        val remote = ComposerTargetSelection { it }
        remote.chooseTurn("owner", "codex", TurnChoice(effort = "medium"))
        assertTrue(local.observe(ComposerTarget(context, 4uL, remote.choices)))
        local.chooseTurn("owner", "codex", TurnChoice(effort = "high"))
        remote.chooseTurn("owner", "codex", TurnChoice(effort = "low"))
        // 版本 5 在用户点选后、宿主写入前到达。即使收到推送，这次选择仍然基于版本 4。
        assertFalse(local.observe(ComposerTarget(context, 5uL, remote.choices)))
        val failure = runCatching {
            local.save { expected, choices ->
                if (expected != 5uL) throw IllegalStateException("stale")
                ComposerTarget(context, 6uL, choices)
            }
        }.exceptionOrNull()
        assertEquals("stale", failure?.message)
        assertTrue(local.writeFailed)
        assertTrue(local.pending)
        assertEquals("high", local.turnChoice("codex", "owner")?.effort)
        assertTrue(local.observe(ComposerTarget(context, 6uL, local.choices)))
        assertFalse(local.pending)
        assertFalse(local.writeFailed)
    }

    @Test
    fun newerSelectionUsesTheRevisionReturnedByTheInFlightWrite() = runBlocking {
        val selection = ComposerTargetSelection()
        selection.chooseTurn("owner", "runtime", TurnChoice(effort = "low"))
        val writes = mutableListOf<Pair<ULong?, String?>>()
        selection.save { baseline, choices ->
            writes += baseline to choices.choices.single().choice.effort
            if (writes.size == 1) selection.chooseTurn("owner", "runtime", TurnChoice(effort = "high"))
            ComposerTarget(ComposerContextKey.NewConversation, writes.size.toULong(), choices)
        }
        assertEquals(listOf(null to "low", 1uL to "high"), writes)
        assertEquals("high", selection.turnChoice("runtime", "owner")?.effort)
        assertEquals(2uL, selection.revision)
        assertFalse(selection.pending)
        assertNull(selection.baseline)
    }
}
