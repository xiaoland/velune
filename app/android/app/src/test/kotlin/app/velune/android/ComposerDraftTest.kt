package app.velune.android

import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerCreation
import app.velune.bindings.application.ComposerPromotion
import app.velune.bindings.application.ComposerInputState
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputBinding
import app.velune.bindings.application.ComposerInputContent
import org.junit.Assert.*
import org.junit.Test

class ComposerDraftTest {
    private val local = ComposerInputContent("编辑中的输入", emptyList())
    private val shared = ComposerInput("shared", 4uL, local.copy(text = "另一端的内容"))
    private val binding = ComposerInputBinding(ComposerContextKey.NewConversation, shared.id, 8uL)

    @Test
    fun directoryReadStartedBeforeSendCannotRefillTheEditorOrReplaceTheNextDraft() {
        val echo = SharedDraftVersion(binding, shared)
        val newer = echo.copy(input = shared.copy(revision = 5uL, content = local))
        for (next in listOf(local.copy(text = ""), local, shared.content)) {
            val draft = ComposerDraft().apply { adopt(shared, binding.revision) }
            assertEquals(shared.content, draft.stageForDelivery(shared.content))
            assertEquals(DraftObservation.KeepLocal, draft.observe(echo, false, false, next))
            assertNull(draft.openClean(newer))
            assertNull(draft.acceptReceipt(newer))
            assertEquals(DraftObservation.KeepLocal, draft.observe(newer, false, false, next))
            val cached = requireNotNull(draft.snapshot(next))
            assertEquals(next, cached.visibleContent)
            assertEquals(shared, cached.input)

            draft.endDelivery()
            draft.edit(next)
            assertEquals(DraftWrite(shared.id, shared.revision, next), draft.prepareWrite(next))
            draft.committed(shared.copy(revision = 6uL, content = next), next)
            val later = newer.copy(input = shared.copy(revision = 7uL, content = local))
            assertEquals(DraftObservation.Replace(local), draft.observe(later, false, false, next))
        }
    }

    @Test
    fun cancelledRegistrationDoesNotSilentlyRejectTheNextSend() {
        val draft = ComposerDraft().apply { adopt(shared, binding.revision) }
        draft.stageForDelivery(shared.content)
        val cancelled = kotlinx.coroutines.CancellationException("interrupted while saving")
        val failure = runCatching {
            draft.registering({ local }) { throw cancelled }
        }.exceptionOrNull()
        assertSame(cancelled, failure)
        assertEquals(local, draft.snapshot(local)?.visibleContent)
        assertNull(draft.acceptReceipt(SharedDraftVersion(binding, shared)))
        assertEquals(local, draft.stageForDelivery(local))
    }

    @Test
    fun registrationFailureAllowsRecoveryOnlyWhenThereIsNoFollowingInput() {
        val echo = SharedDraftVersion(binding, shared)
        val empty = local.copy(text = "")
        for (next in listOf(empty, local, shared.content)) {
            val draft = ComposerDraft().apply { adopt(shared, binding.revision) }
            draft.stageForDelivery(shared.content)
            draft.registrationFailed(next)
            assertEquals(if (next == empty) shared.content else null, draft.acceptReceipt(echo))
            assertEquals(next != empty, draft.pending)
        }
    }

    @Test
    fun aNewerDraftCanArriveBeforeHistoryWithoutDuplicatingTheNextKeystroke() {
        val version = SharedDraftVersion(binding, shared)
        for (earlier in listOf(null, local, local.copy(text = ""))) {
            val draft = ComposerDraft()
            if (earlier != null) draft.restore(SavedDraft(
                shared.copy(revision = 3uL, content = earlier), pending = false, binding = SavedBinding(false, 8uL),
            ))
            assertEquals(shared.content, draft.openClean(version))
            val edited = shared.content.copy(text = shared.content.text + "!")
            draft.edit(edited)
            // 正文到达时完整核对同一目录。不得再把远端文字附加到编辑结果上。
            assertEquals(DraftObservation.KeepLocal, draft.observe(version, false, false, edited))
            assertEquals(DraftWrite(shared.id, shared.revision, edited), draft.prepareWrite(edited))
        }
    }

    @Test
    fun speculativeDraftCannotReplacePendingKeystrokesOrAnInFlightWrite() {
        val first = shared.copy(revision = 3uL)
        val draft = ComposerDraft()
        draft.restore(SavedDraft(first, pending = false, binding = SavedBinding(false, 8uL)))
        assertNull(draft.openClean(SharedDraftVersion(binding, first.copy(revision = 2uL))))
        assertNull(draft.openClean(SharedDraftVersion(binding.copy(inputId = "new"), shared.copy(id = "new"))))
        draft.edit(local)
        val newer = SharedDraftVersion(binding, shared)
        assertNull(draft.openClean(newer))
        val write = draft.prepareWrite(local)
        assertNull(draft.openClean(newer))
        assertEquals(write, draft.outstanding)
        assertEquals(first.revision, draft.baseline)
    }

    @Test
    fun onlyANewerCreationStillBoundToThisDraftCanOpenAConversation() {
        val context = ComposerContextKey.Conversation("owner", "conversation")
        val promoted = binding.copy(context = context)
        val creation = ComposerCreation(shared.id, "owner", "runtime", "conversation", 8uL)
        val directory = ComposerInputState("owner", 9uL, listOf(shared), listOf(promoted), emptyList(), listOf(creation))
        assertEquals(shared, directory.draftFor(context).input)
        assertNull(directory.draftFor(ComposerContextKey.NewConversation).input)
        assertEquals(creation, directory.creationFor(shared.id, after = 7uL))
        assertNull(directory.creationFor(shared.id, after = 8uL))
        assertNull(directory.copy(ownerId = "other").creationFor(shared.id, after = 7uL))
        assertNull(directory.copy(bindings = listOf(binding)).creationFor(shared.id, after = 7uL))
        assertNull(directory.creationFor("another-input", after = 7uL))
    }

    @Test
    fun promotionOnlyForgetsTheOriginalBindingForTheSameInput() {
        val promotion = ComposerPromotion(shared.id, "owner", "created", "runtime", null, "source")
        val context = ComposerContextKey.Conversation("owner", "source")
        val source = binding.copy(context = context)
        val directory = ComposerInputState("owner", 9uL, listOf(shared), listOf(source), emptyList(), emptyList())
        assertEquals(context, promotion.sourceBinding(directory))
        assertNull(promotion.copy(ownerId = "another").sourceBinding(directory))
        assertNull(promotion.copy(sourceDraftId = null).sourceBinding(directory))
        assertNull(promotion.sourceBinding(directory.copy(bindings = listOf(source.copy(inputId = "next")))))
        assertNull(promotion.sourceBinding(null))
    }

    @Test
    fun returningToAThreadUsesTheNewerCleanCopyButNeverSupplantsAnEditOrAnotherBinding() {
        val draft = ComposerDraft()
        draft.adopt(shared, binding.revision)
        val newer = SavedDraft(shared.copy(revision = 5uL, content = local), false, binding = SavedBinding(false, binding.revision))
        assertNull(draft.reopen(newer.copy(pending = true)))
        assertNull(draft.reopen(newer.copy(binding = SavedBinding(false, 10uL))))
        assertNull(draft.reopen(newer.copy(nextInputDuringSubmission = local)))
        assertEquals(local, draft.reopen(newer))
        assertEquals(newer.input, draft.input)
        draft.edit(shared.content)
        assertNull(draft.reopen(newer.copy(input = shared.copy(revision = 6uL))))
    }

    @Test
    fun lostWriteReceiptKeepsOriginalAttemptAndRebasesFollowingEdit() {
        val draft = ComposerDraft()
        draft.adopt(shared, binding.revision)
        draft.edit(local)
        val sent = DraftWrite(shared.id, shared.revision, local)
        assertEquals(sent, draft.prepareWrite(local))
        val next = local.copy(text = "后来的新编辑")
        draft.edit(next)
        assertEquals(sent, draft.prepareWrite(next))
        draft.committed(shared.copy(content = local, revision = 5uL), next)
        assertTrue(draft.pending)
        assertEquals(DraftWrite(shared.id, 5uL, next), draft.prepareWrite(next))
        draft.committed(shared.copy(content = next, revision = 6uL), next)
        assertFalse(draft.pending)
        assertNull(draft.outstanding)
    }

    @Test
    fun replayAfterAnotherDeviceSavedDoesNotRebaseAnUnsentEditOntoThatDevice() {
        val draft = ComposerDraft()
        draft.adopt(shared, binding.revision)
        draft.edit(local)
        draft.prepareWrite(local)
        val next = local.copy(text = "later local edit")
        draft.edit(next)
        draft.committed(shared.copy(revision = 6uL), next)
        assertEquals(DraftWrite(shared.id, shared.revision, next), draft.prepareWrite(next))
    }

    @Test
    fun restoringAnUnboundDraftDoesNotGrantPermissionToReplaceANewerBinding() {
        val draft = ComposerDraft()
        val input = ComposerInput("local", 0uL, local)
        draft.restore(SavedDraft(
            input = input,
            pending = true,
            binding = SavedBinding(unbound = true, revision = 3uL, baseline = 3uL),
        ))
        val newer = SharedDraftVersion(binding, shared)
        assertEquals(DraftObservation.KeepLocal, draft.observe(newer, transfersText = false, scopedDraft = false, visible = local))
        assertEquals(3uL, draft.bindingBaseline)
        assertEquals(8uL, draft.bindingRevision)
        assertEquals(DraftObservation.KeepLocal, draft.observe(newer, transfersText = true, scopedDraft = false, visible = local))
        assertEquals(shared, draft.input)
        assertFalse(draft.unbound)
        assertEquals(DraftWrite(shared.id, null, local), draft.prepareWrite(local))
    }

    @Test
    fun firstReadKeepsKeystrokesAndUsesTheOriginalBasis() {
        val draft = ComposerDraft()
        draft.edit(local)
        val typed = local.copy(text = "正在写的一段")
        draft.edit(typed)
        val version = SharedDraftVersion(binding, shared)
        assertEquals(DraftObservation.KeepLocal, draft.observe(version, false, false, typed))
        assertEquals(DraftObservation.KeepLocal, draft.observe(version, false, false, typed))
        assertEquals(DraftWrite(shared.id, null, typed), draft.prepareWrite(typed))
    }

    @Test
    fun typingIntoACleanEmptyCacheAlsoKeepsTheNewerSharedDraft() {
        val draft = ComposerDraft()
        val blank = shared.copy(revision = 1uL, content = local.copy(text = ""))
        draft.restore(SavedDraft(blank, pending = false, binding = SavedBinding(false, binding.revision)))
        draft.edit(local)
        val version = SharedDraftVersion(binding, shared)
        assertEquals(DraftObservation.KeepLocal, draft.observe(version, false, false, local))
        assertEquals(DraftWrite(shared.id, blank.revision, local), draft.prepareWrite(local))
    }

    @Test
    fun anotherDevicesLaterChangesDoNotSilentlyRebaseAnEdit() {
        val draft = ComposerDraft()
        val blank = shared.copy(revision = 1uL, content = local.copy(text = ""))
        draft.observe(SharedDraftVersion(binding, blank), false, false, blank.content)
        draft.edit(local)
        assertEquals(DraftObservation.KeepLocal, draft.observe(SharedDraftVersion(binding, shared), false, false, local))
        assertEquals(DraftWrite(blank.id, blank.revision, local), draft.prepareWrite(local))
    }

    @Test
    fun scopedPlaceholderIsSafeToReplaceButNotAnotherUsersDraft() {
        val draft = ComposerDraft()
        draft.restore(SavedDraft(ComposerInput("local", 0uL, local), pending = true, binding = SavedBinding(unbound = true)))
        val empty = shared.copy(revision = 1uL, content = local.copy(text = ""))
        draft.observe(SharedDraftVersion(binding, empty), transfersText = true, scopedDraft = true, visible = local)
        assertEquals(binding.revision, draft.bindingBaseline)
        assertEquals(DraftObservation.KeepLocal, draft.observe(
            SharedDraftVersion(binding.copy(revision = 9uL), shared), transfersText = true, scopedDraft = true, visible = local))
        assertNull(draft.bindingBaseline)
    }
}
