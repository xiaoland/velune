package app.velune.android

import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputBinding
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerInputState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CleanDraftIndexTest {
    private val key = "device/notes"
    private val cached = ComposerInput("input", 4uL, ComposerInputContent("上一个版本", emptyList()))
    private val newer = cached.copy(
        revision = 5uL,
        content = ComposerInputContent("另一端的新内容", listOf(ComposerAttachment("file", "notes.txt", 10uL))),
    )
    private val binding = ComposerInputBinding(ComposerContextKey.Conversation("owner", "notes"), cached.id, 3uL)
    private val directory = ComposerInputState("owner", 12uL, listOf(newer), listOf(binding), emptyList(), emptyList())
    private val saved = SavedComposerInput(
        SavedDraft(cached, false, binding = SavedBinding(false, binding.revision)),
        SavedTargetSelection(null, 6uL, true, 5uL), 9uL, null,
        listOf(RetainedComposerInput(cached.content, outcomeUnknown = true)),
    )

    @Test
    fun returningAfterRestartAlreadyHasTheTextObservedInAnotherConversation() {
        val copies = CleanDraftIndex()
        copies.record(key, saved)
        val updated = copies.updates("device", "device/other", directory) { saved }.getValue(key)
        val reopened = SavedComposerInput.decode(updated.encode())
        assertEquals(saved.copy(draft = saved.draft.copy(input = newer)), reopened)
        copies.record(key, reopened)
        val delayed = directory.copy(inputs = listOf(cached))
        for (state in listOf(directory, delayed)) {
            assertTrue(copies.updates("device", "device/other", state) { error("不重复读取旧版本") }.isEmpty())
        }
    }

    @Test
    fun editingLeavingOrAwaitingAReceiptProtectsTheLocalCopy() {
        val copies = CleanDraftIndex()
        val draft = saved.draft
        for (local in listOf(
            saved.copy(draft = draft.copy(pending = true)),
            saved.copy(draft = draft.copy(binding = SavedBinding(true, binding.revision))),
            saved.copy(draft = draft.copy(outstanding = DraftWrite(cached.id, cached.revision, cached.content))),
            saved.copy(draft = draft.copy(nextInputDuringSubmission = cached.content)),
            saved.copy(creation = PendingComposerCreation(cached.id, "owner", "runtime", "notes")),
            null,
        )) {
            copies.record(key, saved)
            copies.record(key, local)
            assertTrue(copies.updates("device", "device/other", directory) { local }.isEmpty())
        }
    }

    @Test
    fun cannotWriteAcrossDevicesOwnersOrBindingsOrReplaceTheOpenEditor() {
        val copies = CleanDraftIndex()
        copies.record(key, saved)
        assertTrue(copies.updates("other", "other/notes", directory) { saved }.isEmpty())
        assertTrue(copies.updates("device", key, directory) { saved }.isEmpty())
        for (state in listOf(
            directory.copy(ownerId = "other"),
            directory.copy(bindings = listOf(binding.copy(inputId = "replacement"))),
            directory.copy(bindings = listOf(binding.copy(revision = 7uL))),
            directory.copy(bindings = emptyList()),
        )) {
            assertTrue(copies.updates("device", "device/other", state) { saved }.isEmpty())
        }
    }
}
