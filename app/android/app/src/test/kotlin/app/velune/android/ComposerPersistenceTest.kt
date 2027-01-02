package app.velune.android

import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputBinding
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerSubmissionRegistration
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class ComposerPersistenceTest {
    @Test
    fun restoresIndependentRevisionsAndAnUnacknowledgedWriteFromVersionTwo() {
        val record = """
            {
              "version":2, "id":"local", "revision":"12", "text":"submitted", "attachments":[],
              "pending":true, "baseline":"11", "unbound":true, "directoryRevision":"90",
              "bindingRevision":"34", "bindingBaseline":"33",
              "target":{"runtime":"pi", "owner":"owner", "choices":[], "edited":true},
              "targetRevision":"56", "targetPending":false, "targetBaseline":"55",
              "draftWrite":{"inputId":"local", "expectedRevision":"10", "text":"attempt", "attachments":[]},
              "retainedInputs":[{"text":"older", "attachments":[], "outcomeUnknown":true}]
            }
        """.trimIndent()
        val saved = SavedComposerInput.decode(record)
        val restored = ComposerDraft().apply { restore(saved.draft) }
        assertEquals(11uL, restored.baseline)
        assertEquals(34uL, restored.bindingRevision)
        assertEquals(33uL, restored.bindingBaseline)
        assertEquals(90uL, saved.directoryRevision)
        assertEquals(56uL, saved.target.revision)
        assertEquals(55uL, saved.target.baseline)
        assertFalse(saved.target.pending)
        assertEquals(DraftWrite("local", 10uL, ComposerInputContent("attempt", emptyList())), restored.outstanding)
        assertEquals(saved, SavedComposerInput.decode(saved.encode()))
        val uploaded = saved.copy(retainedInputs = saved.retainedInputs.map { it.copy(uploaded = true) })
        assertEquals(uploaded, SavedComposerInput.decode(uploaded.encode()))
        assertEquals("33", JSONObject(saved.encode()).getString("bindingBaseline"))
        val picked = ComposerTargetSelection().apply {
            chooseTurn("owner", "pi", app.velune.bindings.application.TurnChoice(
                model = app.velune.bindings.conversation.ModelSelection.Native(null, "manual"),
            ), pickedModel = true)
        }
        val cached = saved.copy(target = picked.snapshot())
        assertEquals(cached, SavedComposerInput.decode(cached.encode()))
    }

    @Test
    fun newerInputStaysVisibleAfterRestartWithoutCreatingAnUnknownDraftLocally() {
        val submitted = ComposerInputContent("submitted", emptyList())
        val following = ComposerInputContent("next", emptyList())
        val draft = ComposerDraft().apply {
            adopt(ComposerInput("draft", 7uL, submitted), 5uL)
            stageForDelivery(submitted)
        }
        val pending = ComposerSubmissionRegistration("submission:123:nonce",
            ComposerContextKey.Conversation("owner", "original-conversation"), "draft", 7uL, submitted)
        val saved = SavedComposerInput(
            draft = requireNotNull(draft.snapshot(visible = following)),
            target = SavedTargetSelection(choices = null, revision = null, pending = false, baseline = null),
            directoryRevision = null,
            creation = null,
            retainedInputs = emptyList(),
            pendingSubmissions = listOf(pending),
        )
        val decoded = SavedComposerInput.decode(saved.encode())
        val restored = ComposerDraft().apply { restore(decoded.draft) }
        assertEquals(following, decoded.draft.visibleContent)
        assertEquals(pending, decoded.pendingSubmissions.single())
        assertTrue(decoded.retainedInputs.isEmpty())
        assertTrue(restored.pending)
        assertEquals(7uL, restored.baseline)
    }

    @Test
    fun restartDoesNotTreatAnOptimisticallyClearedInputAsADeliberateDeletion() {
        val original = ComposerInputContent("original", emptyList())
        val staged = ComposerDraft().apply { adopt(ComposerInput("draft", 7uL, original), 5uL) }
        staged.stageForDelivery(original)
        val saved = requireNotNull(staged.snapshot(visible = ComposerInputContent("", emptyList())))
        val restored = ComposerDraft().apply { restore(saved, checkingSubmission = true) }
        val shared = SharedDraftVersion(ComposerInputBinding(ComposerContextKey.NewConversation, "draft", 5uL),
            ComposerInput("draft", 9uL, original))
        assertEquals(DraftObservation.Replace(original),
            restored.observe(shared, transfersText = false, scopedDraft = false, visible = saved.visibleContent))
    }

    @Test
    fun reconnectChecksInterruptedDeliveryWithoutSealingAnActiveAttempt() = runBlocking {
        val interrupted = ComposerSubmissionRegistration("submission:1:interrupted", ComposerContextKey.NewConversation,
            "draft", 7uL, ComposerInputContent("original", emptyList()))
        val active = interrupted.copy(submissionId = "submission:2:active")
        val checks = SubmissionChecks { _, _ -> error("Must not bypass refresh admission") }
        val queried = mutableListOf<String>()
        checks.restore(listOf(interrupted), emptyList())
        checks.begin(active)
        checks.refresh { queried.add(it) }
        assertEquals(listOf(interrupted.submissionId), queried)

        queried.clear()
        checks.finish(active.submissionId)
        checks.refresh { queried.add(it) }
        assertEquals(listOf(interrupted.submissionId, active.submissionId), queried)
    }

    @Test
    fun latePromotionCannotRemoveANewInputStoredUnderTheSameKey() {
        val input = ComposerInput("first", 2uL, ComposerInputContent("text", emptyList()))
        val draft = ComposerDraft().apply { adopt(input, 1uL) }
        val saved = SavedComposerInput(
            draft = requireNotNull(draft.snapshot(visible = input.content)),
            target = SavedTargetSelection(null, null, false, null),
            directoryRevision = null,
            creation = PendingComposerCreation(input.id, "owner", "pi", "created"),
            retainedInputs = emptyList(),
        )
        assertTrue(saved.belongsToInput(input.id))
        val next = saved.copy(draft = saved.draft.copy(input = input.copy(id = "second")))
        assertFalse(next.belongsToInput(input.id))
        assertFalse(next.belongsToInput("second"))
        assertTrue(next.copy(creation = null).belongsToInput("second"))
    }

    @Test
    fun legacyCreationKeepsTheMigratedTarget() {
        val legacy = JSONObject("""
            {
              "version":1, "id":"local", "revision":"1", "text":"hello", "attachments":[],
              "pending":true, "unbound":false, "runtime":"pi", "runtimeOwner":"owner", "choices":[], "edited":true,
              "creation":{"input":"local", "owner":"owner", "runtime":"pi", "conversation":"chat"}
            }
        """.trimIndent())
        val migrated = SavedComposerInput.migrateLegacy(legacy)
        assertTrue(migrated.target.pending)
        assertEquals("pi", migrated.target.choices?.runtimeId)
        assertEquals(migrated.target.choices, migrated.creation?.choices)
        assertEquals(migrated, SavedComposerInput.decode(migrated.encode()))
    }
}
