package app.velune.android

import app.velune.bindings.application.Command
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerTargetBasis
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.ComposerTargetRequest
import app.velune.bindings.application.ConversationUsage
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.HistoryComposerInput
import app.velune.bindings.application.NewConversationChoice
import app.velune.bindings.application.NextTurnInput
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.TranscriptCursor
import app.velune.bindings.application.TranscriptDeliveryDisposition
import app.velune.bindings.conversation.ConversationActions
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle
import app.velune.bindings.conversation.FollowUp
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TranscriptItem
import app.velune.bindings.conversation.TranscriptOutlineEntry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ConversationTranscriptTest {
    private var disposition = TranscriptDeliveryDisposition.REPLACE
    private val transcript = ConversationTranscript({ _, _, _, _ -> disposition }, FakeSubmissionEcho)

    @Test
    fun keepsInstalledRowsWhenDeltaCannotResolveItsMembers() {
        val initial = snapshot()
        assertTrue(transcript.install(initial, null))
        disposition = TranscriptDeliveryDisposition.APPLY_DELTA
        val delta = initial.copy(
            cursor = TranscriptCursor(1uL, 2uL),
            base = initial.cursor,
            messageIds = listOf("user", "missing"),
            messages = emptyList(),
        )

        assertFalse(transcript.install(delta, initial))
        assertTrue(transcript.needsFullSnapshot)
        assertEquals(initial, transcript.snapshot)
        assertEquals(listOf("message:user"), transcript.entries().map { it.key })

        disposition = TranscriptDeliveryDisposition.REPLACE
        assertTrue(transcript.install(delta.copy(base = null, messageIds = emptyList(), transcriptItems = emptyList()), initial))
        assertFalse(transcript.needsFullSnapshot)
        assertTrue(transcript.entries().isEmpty())
    }

    @Test
    fun loadedBodyFollowsStampWithinGenerationAndCannotCrossGeneration() {
        val initial = snapshot()
        val loaded = message(1uL, "loaded body")
        assertTrue(transcript.install(initial, null))
        assertTrue(transcript.installPayloads(initial, listOf(loaded)))
        assertEquals(loaded, transcript.message("user"))

        disposition = TranscriptDeliveryDisposition.APPLY_DELTA
        val unchanged = initial.copy(cursor = TranscriptCursor(1uL, 2uL), base = initial.cursor, messages = emptyList())
        assertTrue(transcript.install(unchanged, initial))
        assertEquals(loaded, transcript.message("user"))

        val updated = message(2uL, "new body")
        val changed = unchanged.copy(cursor = TranscriptCursor(1uL, 3uL), base = unchanged.cursor, messages = listOf(updated))
        assertTrue(transcript.install(changed, unchanged))
        assertEquals(updated, transcript.message("user"))
        transcript.installPayloads(initial, listOf(loaded))
        assertEquals(updated, transcript.message("user"))

        val updatedPayload = message(2uL, "loaded new body")
        assertTrue(transcript.installPayloads(changed, listOf(updatedPayload)))
        assertEquals(updatedPayload, transcript.message("user"))

        disposition = TranscriptDeliveryDisposition.REPLACE
        val replaced = initial.copy(cursor = TranscriptCursor(2uL, 1uL), messages = listOf(updated))
        assertTrue(transcript.install(replaced, changed))
        assertFalse(transcript.installPayloads(changed, listOf(updatedPayload)))
        assertEquals(updated, transcript.message("user"))
    }

    @Test
    fun aDeferredReadFailureBelongsOnlyToItsOriginalGenerationAndMessageStamp() {
        val initial = snapshot()
        val read = PayloadRequest(initial.cursor.generation, 1uL, "读取失败")
        val state = ConversationState(
            transcript = TranscriptState(payloadRequests = mapOf("user" to read)),
            failure = "发送失败",
        )
        assertTrue(transcript.install(initial, null))
        assertEquals(read, transcript.project(state, null, false).transcript.payloadRequests["user"])
        val changed = initial.copy(messages = listOf(message(2uL, "changed")))
        assertTrue(transcript.install(changed, initial))
        val projected = transcript.project(state, null, false)
        assertTrue(projected.transcript.payloadRequests.isEmpty())
        assertEquals("发送失败", projected.failure)
        val reset = initial.copy(cursor = TranscriptCursor(2uL, 1uL))
        assertTrue(transcript.install(reset, changed))
        assertTrue(transcript.project(state, null, false).transcript.payloadRequests.isEmpty())
    }

    @Test
    fun onlyDirectDeliveryCreatesAnOptimisticBubbleWithAStableReceipt() {
        val initial = snapshot()
        val send = TurnDestination.Send(initial, "submission:1:send")
        val create = TurnDestination.Create(ConversationTarget.New("runtime", cwd = null), "submission:1:create")
        val queue = TurnDestination.Queue(initial, "submission:1:queue")
        val steer = TurnDestination.Steer(initial, "submission:1:steer")
        assertEquals(send.submissionId, send.optimisticSubmissionId)
        assertEquals(create.submissionId, create.optimisticSubmissionId)
        assertNull(queue.optimisticSubmissionId)
        assertNull(steer.optimisticSubmissionId)
        assertEquals("submission:1:queue", queue.submissionId)
        assertEquals("submission:1:steer", steer.submissionId)
    }

    @Test
    fun deferredExternalQueueUsesHolderRuntimeWithoutLocalNextTurn() {
        val external = snapshot().copy(contextRuntimeId = "holder", actions = ConversationActions(InputAccess.EXTERNAL_QUEUE, true, false, false))
        val queued = TurnDestination.Queue(external, "submission:1:queue")
        val turn = composeTurnRequest("answer", emptyList(), null)
        val command = queued.deferred(null, turn) as Command.EditSendQueue
        val operation = command.operation as SendQueueOperation.Add
        assertEquals("holder", command.runtimeId)
        assertEquals("runtime", operation.sourceRuntimeId)
        assertEquals("holder", operation.targetRuntimeId)
        assertNull(operation.selection)
        assertEquals(turn, operation.turn)
    }

    @Test
    fun snapshotRefreshKeepsLocalEditsAndPendingOperations() {
        val initial = snapshot()
        val state = ConversationState(
            composer = ComposerState(draft = "still typing", uploadingAttachment = true),
            queue = SendQueueState(changesInProgress = setOf("head"), notice = "refresh"),
            execution = TurnExecutionState(selectedRuntimeId = "other", switchingRuntime = true),
            collaboration = CollaborationState(failure = "retry"),
        )
        assertTrue(transcript.install(initial, null))
        val projected = transcript.project(state, null, false)
        assertEquals(state.composer, projected.composer)
        assertEquals(setOf("head"), projected.queue.changesInProgress)
        assertEquals("refresh", projected.queue.notice)
        assertTrue(projected.execution.switchingRuntime)
        assertEquals("other", projected.execution.selectedRuntimeId)
        assertEquals("retry", projected.collaboration.failure)
        assertEquals(initial.actions.canSwitch, projected.execution.canSwitch)
    }

    @Test
    fun latePayloadFailureCannotReplaceARequestWithTheSameStamp() {
        val first = PayloadRequest(1uL, 2uL)
        val retry = first.copy()
        val state = TranscriptState(payloadRequests = mapOf("id" to retry))
        val afterLateFailure = state.finishPayload("id", first, "old failure")
        assertNull(afterLateFailure.payloadRequests["id"]?.failure)
        assertEquals("retry failed", afterLateFailure.finishPayload("id", retry, "retry failed").payloadRequests["id"]?.failure)
        assertTrue(afterLateFailure.finishPayload("id", retry, null).payloadRequests.isEmpty())
    }

    @Test
    fun unchangedAndFailedReadsCannotEraseAnAcceptedMessageBeforeItsNativeEcho() {
        val original = snapshot().copy(runState = RunState.IDLE)
        val accepted = OutgoingMessage(
            "submission", ComposerInputContent("new prompt", emptyList()), "row", acknowledged = true,
        )
        assertTrue(transcript.install(original, null))
        assertEquals(accepted, transcript.reconcile(accepted, justAcknowledged = false))
        val failed = original.copy(cursor = TranscriptCursor(1uL, 2uL), runState = RunState.FAILED)
        assertTrue(transcript.install(failed, original))
        val shown = transcript.project(ConversationState(), accepted, justAcknowledged = false)
        assertEquals(accepted, shown.outgoing)
        assertNull(shown.submissionProgress)
        val echo = failed.copy(
            cursor = TranscriptCursor(1uL, 3uL), messageIds = listOf("user", "echo"),
            messages = failed.messages + message(2uL, "new prompt").copy(id = "echo"),
            transcriptOutline = failed.transcriptOutline + TranscriptOutlineEntry("later", "echo"),
        )
        assertTrue(transcript.install(echo, failed))
        assertNull(transcript.reconcile(accepted, justAcknowledged = false))
    }

    @Test
    fun publishedNativeEchoConsumesOptimisticBubble() {
        val outgoing = OutgoingMessage("submission", ComposerInputContent("prompt", emptyList()), null, acknowledged = true)
        assertEquals(outgoing, transcript.reconcile(outgoing, justAcknowledged = true))
        assertTrue(transcript.install(snapshot(), null))

        val state = transcript.project(ConversationState(outgoing = outgoing), outgoing, justAcknowledged = true)
        assertNull(state.outgoing)
        assertEquals(1, state.transcript.entries.size)
    }

    @Test
    fun liveDeliveryKeepsTheCoreWindowAndCanLoadEarlierRows() {
        val latest = snapshot().copy(olderCursor = "before-latest")
        assertTrue(transcript.install(latest, null))
        disposition = TranscriptDeliveryDisposition.APPLY_DELTA
        val live = latest.copy(
            cursor = TranscriptCursor(1uL, 2uL), base = latest.cursor, runState = RunState.RUNNING,
            messageIds = listOf("user", "new"),
            messages = listOf(message(1uL, "next prompt").copy(id = "new")),
            transcriptItems = latest.transcriptItems + TranscriptItem.Message("message:new", "new"),
        )
        assertTrue(transcript.install(live, latest))
        assertEquals("before-latest", transcript.snapshot?.olderCursor)
        val earlier = live.copy(
            cursor = TranscriptCursor(1uL, 3uL), base = live.cursor, olderCursor = null,
            messageIds = listOf("earlier", "user", "new"),
            messages = listOf(message(1uL, "earlier prompt").copy(id = "earlier")),
            transcriptItems = listOf(TranscriptItem.Message("message:earlier", "earlier")) + live.transcriptItems,
        )
        assertTrue(transcript.install(earlier, live))
        assertEquals(listOf("message:earlier", "message:user", "message:new"), transcript.entries().map { it.key })
        assertNull(transcript.snapshot?.olderCursor)
    }

    @Test
    fun externalTurnEndingWithoutNewMessagesRestoresSendAndKeepsTheNextDraft() {
        val busy = snapshot().copy(
            runState = RunState.ELSEWHERE,
            actions = ConversationActions(InputAccess.EXTERNAL_EXECUTION, false, false, false),
        )
        val local = ConversationState(loading = false, composer = ComposerState(ready = true, draft = "next"))
        assertTrue(transcript.install(busy, null))
        val blocked = transcript.project(local, null, false)
        assertTrue(blocked.canEditDraft)
        assertNull(blocked.submitAction(recovering = false))

        disposition = TranscriptDeliveryDisposition.APPLY_DELTA
        val released = busy.copy(
            cursor = TranscriptCursor(1uL, 2uL), base = busy.cursor, messages = emptyList(),
            runState = RunState.FAILED, actions = ConversationActions(InputAccess.EDITABLE, true, false, false),
        )
        assertTrue(transcript.install(released, busy))
        val ready = transcript.project(blocked, null, false)
        assertEquals(local.composer.content, ready.composer.content)
        assertEquals(blocked.transcript.entries, ready.transcript.entries)
        assertTrue(ready.inputReady)
        assertTrue(ready.controls.canSend)
        assertEquals(SubmitAction.SEND, ready.submitAction(recovering = false))
    }

    @Test
    fun openingPageCannotRestoreSendPermissionAfterAnotherDeviceTakesControl() {
        val page = snapshot()
        val request = ComposerTargetRequest("runtime", "chat")
        val refresh = ComposerRefresh("owner", request)
        val choices = ComposerTargetChoices(null, null, emptyList(), false)
        val basis = ComposerTargetBasis(
            request, "owner", refresh.context, "runtime",
            NextTurnInput("runtime", null, emptyList(), newConversation = NewConversationChoice.LastChosen),
            historyInput = HistoryComposerInput(page.actions, null),
        )
        val initial = SnapshotResult(page, basis)
        assertEquals(basis, refresh.deliveredBasis(initial, page, choices))
        assertNull(refresh.deliveredBasis(initial, page, choices.copy(runtimeId = "different")))

        // 控制权变化不要求出现新轮次或换模型。
        val changed = page.copy(
            cursor = TranscriptCursor(1uL, 2uL),
            actions = ConversationActions(InputAccess.EXTERNAL_CONTROLLER, false, false, false),
        )
        assertNull(refresh.deliveredBasis(initial, changed, choices))
    }

    private fun snapshot() = DeliveredSnapshot(
        cursor = TranscriptCursor(1uL, 1uL),
        base = null,
        messageIds = listOf("user"),
        messages = listOf(message(1uL, "prompt")),
        conversation = ConversationSummary(
            id = "chat", title = ConversationTitle.Native("Chat"), updatedAtUnixMs = null, createdAtUnixMs = null,
            runtimeId = "runtime", cwd = null, canRename = false, canDelete = false,
            parentConversationId = null, nativeReadState = null,
        ),
        contextRuntimeId = "runtime",
        resourceId = null,
        modelRecordKey = null,
        runState = RunState.RUNNING,
        transcriptTurns = emptyList(),
        usage = ConversationUsage(),
        transcriptItems = listOf(TranscriptItem.Message("message:user", "user")),
        transcriptOutline = listOf(TranscriptOutlineEntry("row", "user")),
        transcriptMessageIdentities = emptyList(),
        messageIdentityConfirmations = emptyList(),
        pendingInteractions = emptyList(),
        actions = ConversationActions(InputAccess.EDITABLE, true, true, false),
        followUp = FollowUp(
            queue = emptyList(), paused = null, waiting = null, canStopSubAgents = false, canQueue = false,
            canSteer = false, canResume = false, canCompact = false, isCompacting = false, editable = emptyList(), canFork = false,
        ),
        subAgents = emptyList(),
        collaborators = emptyList(),
    )

    private fun message(stamp: ULong, body: String) =
        DeliveredMessage(stamp, true, "user", MessageRole.USER, null, listOf(DeliveredBlock.Text(body)))
}
