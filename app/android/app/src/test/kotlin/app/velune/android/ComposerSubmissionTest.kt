package app.velune.android

import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ManagedModelUnavailableReason
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ContextPreparation
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle
import app.velune.bindings.conversation.ControlHandoff
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.ExternalController
import app.velune.bindings.conversation.TakeoverAvailability
import app.velune.bindings.conversation.TakeoverMethod
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.QueueWait
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.QueuedMessageEditContext
import app.velune.bindings.conversation.RunState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ComposerSubmissionTest {
    private val turn = NextTurn(
        runtimeId = "current", runtimeType = null, choice = TurnChoice(), hasCurrent = true,
        models = emptyList(), model = null, modelName = null, chosenModelUnavailable = false, canStart = true, efforts = emptyList(),
        permissionModes = emptyList(), permissionMode = null, currentPermissionMode = null,
    )
    @Test
    fun dockedComposerUsesOneProgressForWidthGapAndCorners() {
        val resting = composerDockFrame(0f)
        assertEquals(12f, resting.horizontalInsetDp, 0.001f)
        assertEquals(8f, resting.restingGapDp, 0.001f)
        assertEquals(24f, resting.bottomRadiusDp, 0.001f)

        val halfway = composerDockFrame(0.5f)
        assertEquals(6f, halfway.horizontalInsetDp, 0.001f)
        assertEquals(4f, halfway.restingGapDp, 0.001f)
        assertEquals(12f, halfway.bottomRadiusDp, 0.001f)

        val docked = composerDockFrame(1f)
        assertEquals(0f, docked.horizontalInsetDp, 0.001f)
        assertEquals(0f, docked.restingGapDp, 0.001f)
        assertEquals(0f, docked.bottomRadiusDp, 0.001f)
        assertEquals(20f, docked.topRadiusDp, 0.001f)
    }

    @Test
    fun anUnavailableSelectionCannotMasqueradeAsTheCatalogDefault() {
        val blocked = turn.copy(
            choice = TurnChoice(model = ModelSelection.Native(null, "retired")),
            modelName = "Available", chosenModelUnavailable = true,
        )
        assertEquals("retired", blocked.executionSummary().model)
    }

    @Test
    fun aDisabledManagedSelectionKeepsItsBlockingReasonVisible() {
        val blocked = turn.copy(
            choice = TurnChoice(model = ModelSelection.Managed("provider/model")),
            modelName = "Disabled model", chosenModelUnavailable = true,
            modelUnavailableReason = ManagedModelUnavailableReason.PROVIDER_DISABLED,
        )
        assertEquals("Disabled model（已停用）", blocked.executionSummary().model)
        assertTrue(blocked.unavailableModelMessage().contains("请启用对应提供商或模型路由"))
    }

    @Test
    fun anEmptyRouteKeepsItsBlockingReasonVisible() {
        val blocked = turn.copy(
            choice = TurnChoice(model = ModelSelection.Managed("route")),
            modelName = "Route", chosenModelUnavailable = true,
            modelUnavailableReason = ManagedModelUnavailableReason.NO_AVAILABLE_MEMBERS,
        )
        assertEquals("Route（无可用成员）", blocked.executionSummary().model)
        assertTrue(blocked.unavailableModelMessage().contains("没有可用成员"))
    }

    @Test
    fun aDisabledEnvironmentHarnessKeepsItsOwnNameAndExplainsTheEnvironment() {
        val harness = HarnessLabel(
            "agent", "Agent", "codex", enabled = false,
            customEnvironmentName = "Build host", agentEnabled = true,
        )
        assertEquals("Agent（已停用）", harness.displayName)
        assertTrue(harness.availabilityMessage!!.contains("运行环境「Build host」已停用"))
    }

    private val failed = ConversationState(
        runState = RunState.FAILED,
        controls = TurnControls(canResume = true),
        loading = false,
        composer = ComposerState(ready = true),
        execution = TurnExecutionState(nextTurn = turn, selectedRuntimeId = turn.runtimeId),
        contextRuntimeId = turn.runtimeId,
    )
    private val child = failed.copy(
        conversation = ConversationSummary(
            id = "child", title = ConversationTitle.Native("Child"), updatedAtUnixMs = null, createdAtUnixMs = null,
            runtimeId = turn.runtimeId, cwd = null,
            canRename = false, canDelete = false, parentConversationId = "parent", nativeReadState = null,
        ),
    )
    private val file = ComposerAttachment("draft", "file.txt", 10uL)
    private val head = QueuedMessage("head", text = "next", attachments = emptyList())
    private val paused = failed.copy(queue = failed.queue.copy(messages = listOf(head), pause = QueuePause.TURN_FAILED))
    private val preparing = ContextPreparation("head", "work", "next", true, false, true, false)

    @Test
    fun externalQueueUsesHolderSettingsWithoutLocalNextTurnAndScopesTakeoverFailure() {
        val owner = ExternalController("Codex", true, TakeoverAvailability("owner", TakeoverMethod.SESSION, null, null))
        val current = failed.copy(
            conversation = child.conversation!!.copy(id = "existing", parentConversationId = null),
            controls = TurnControls(inputAccess = InputAccess.EXTERNAL_QUEUE, canQueue = true, externalController = owner),
            execution = TurnExecutionState(),
            composer = ComposerState(draft = "draft", ready = true),
        )
        assertTrue(current.canSubmitNextTurn)
        assertEquals(SubmitAction.QUEUE, current.submitAction(false))
        assertFalse(current.executionSettings().canEdit)
        val request = checkNotNull(current.takeoverRequest)
        assertFalse(current.copy(takeoverPending = request).canSubmitNextTurn)
        val failedTakeover = current.copy(takeoverFailure = TakeoverFailure(request, "failure"))
        assertEquals("failure", failedTakeover.currentTakeoverFailure)
        assertNull(failedTakeover.copy(conversation = current.conversation!!.copy(id = "other")).currentTakeoverFailure)
        val changed = owner.copy(takeover = owner.takeover.copy(ownerToken = "new"))
        assertNull(failedTakeover.copy(controls = current.controls.copy(externalController = changed)).currentTakeoverFailure)
        val unavailable = owner.copy(takeover = owner.takeover.copy(method = null, unavailableReason = "running"))
        assertNull(failedTakeover.copy(controls = current.controls.copy(externalController = unavailable)).takeoverRequest)
        assertNull(failedTakeover.copy(controls = current.controls.copy(externalController = unavailable)).currentTakeoverFailure)
        assertNull(failedTakeover.copy(controls = TurnControls()).currentTakeoverFailure)
        assertEquals("draft", failedTakeover.composer.draft)
    }

    @Test
    fun interruptedTurnReleasesSendEvenWhenTheUserTypedAnotherDraftBeforeTheReceipt() {
        val first = failed.copy(composer = failed.composer.copy(draft = "first"))
        val message = OutgoingMessage("first-id", first.composer.content, null)
        for (action in listOf(null, FollowUpSubmission.QUEUE, FollowUpSubmission.STEER)) {
            val pending = first.beginTurnSubmission(message.takeIf { action == null }, action)
            val waiting = pending.copy(composer = failed.composer.copy(draft = "next", attachments = listOf(file)))
            val previousFinished = waiting.finishAction(turnSubmission = false)
            assertFalse(previousFinished.canSubmitNextTurn)
            assertEquals(pending.submissionProgress, previousFinished.submissionProgress)
            val finished = previousFinished.copy(busy = true, submittingFollowUp = action).finishAction(turnSubmission = true)
            assertFalse(finished.pendingOperation)
            assertNull(finished.submissionProgress)
            assertNull(finished.outgoing)
            assertEquals(waiting.composer.content, finished.composer.content)
            assertTrue(finished.canSubmitNextTurn)
            assertEquals(SubmitAction.SEND, finished.submitAction(recovering = false))
        }
        val accepted = message.copy(acknowledged = true)
        val finished = first.beginTurnSubmission(message).copy(outgoing = accepted).finishAction(turnSubmission = true)
        assertEquals(accepted, finished.outgoing)
        assertNull(finished.submissionProgress)
    }

    @Test
    fun executionSettingsUseTheAccessRulesOfTheirOwnEditor() {
        assertEquals(ExecutionSettingsAccess.READ_ONLY, child.executionSettings().access)
        assertFalse(child.executionSettings().canEdit)
        assertFalse(failed.copy(composer = ComposerState(uploadingAttachment = true)).executionSettings().canEdit)
        assertTrue(failed.copy(busy = true).executionSettings().canEdit)
        assertFalse(failed.copy(submittingTurn = true).executionSettings().canEdit)
        assertTrue(failed.executionSettings().canEdit)

        val choice = TurnChoice(model = turn.model)
        val message = ExecutionSettingsState.forMessage(
            runtime = turn.runtimeId, choice = choice, next = turn,
            locked = false, loading = false, catalogFailure = "retry",
        )
        assertTrue(message.canEdit)
        assertTrue(message.turn.canSwitch)
        assertEquals(choice, message.turn.explicitTurnChoice)
        assertEquals("retry", message.turn.modelCatalogFailure)
    }

    @Test
    fun turnReferencesUseAttachmentIdsInSelectionOrder() {
        val second = file.copy(id = "second:version")
        assertEquals(listOf("composer:draft", "composer:second:version"), listOf(file, second).turnReferences())
    }

    @Test
    fun requestCarriesOnlyExplicitEffortAndPermission() {
        val next = turn.copy(
            effectiveEffort = "high",
            choice = TurnChoice(effort = "high", permissionMode = "full_access"),
        )
        val displayed = failed.execution.copy(nextTurn = next)
        val automatic = composeTurnRequest("draft", listOf("composer:1"), displayed.explicitTurnChoice)
        assertNull(automatic.effort)
        assertNull(automatic.permissionMode)
        val selected = TurnChoice(effort = "medium", permissionMode = "read_only")
        val explicit = composeTurnRequest("draft", emptyList(), selected)
        assertEquals("medium", explicit.effort)
        assertEquals("read_only", explicit.permissionMode)
        assertNull(composeTurnRequest("steer", emptyList(), selected, startsNewTurn = false).effort)
    }

    @Test
    fun delayedLocalEnqueueDoesNotClearANewDraftWithTheSameText() {
        val draft = ComposerDraft()
        val text = ComposerState(draft = "follow up", ready = true, disconnected = true)
        draft.edit(text.content)
        val sameInput = draft.pendingClear()
        assertTrue(sameInput())
        assertTrue(failed.copy(composer = text).canSubmitNextTurn)
        draft.edit(text.copy(draft = "").content)
        draft.edit(text.content)
        assertFalse(sameInput())
    }

    @Test
    fun onlyAnEmptyDraftOnTheOriginalRuntimeCanContinue() {
        assertEquals(SubmitAction.RESUME, failed.submitAction(false))
        assertEquals(SubmitAction.RESUME, failed.copy(composer = failed.composer.copy(draft = "   \n")).submitAction(false))
        assertEquals(SubmitAction.SEND, failed.copy(composer = failed.composer.copy(draft = "next")).submitAction(false))
        assertEquals(SubmitAction.SEND, failed.copy(composer = failed.composer.copy(attachments = listOf(file))).submitAction(false))
        assertEquals(SubmitAction.SEND, failed.copy(execution = failed.execution.copy(selectedRuntimeId = "other")).submitAction(false))
        assertEquals(SubmitAction.SEND, failed.copy(controls = failed.controls.copy(canResume = false)).submitAction(false))
        assertEquals(SubmitAction.SEND, failed.copy(controls = failed.controls.copy(canSend = false)).submitAction(false))
        assertNull(failed.submitAction(recovering = true))
        assertNull(child.submitAction(false))
        assertNull(failed.copy(controls = failed.controls.copy(inputAccess = InputAccess.EXTERNAL_CONTROLLER)).submitAction(false))
        assertNull(failed.copy(controls = failed.controls.copy(controlHandoff = ControlHandoff.RELEASED)).submitAction(false))
    }

    @Test
    fun catalogDisplayStatesDoNotDisableSend() {
        val draft = failed.copy(composer = failed.composer.copy(draft = "next"))
        for (execution in listOf(
            draft.execution.copy(loadingModelCatalog = true),
            draft.execution.copy(modelCatalogFailure = "offline"),
            draft.execution.copy(modelCatalogNote = "retained", modelCatalogFailure = "offline"),
            draft.execution.copy(catalogModels = emptyList()),
            draft.execution.copy(explicitTurnChoice = TurnChoice(model = app.velune.bindings.conversation.ModelSelection.Native(null, "saved"))),
        )) {
            val state = draft.copy(execution = execution)
            assertTrue(state.canSubmitNextTurn)
            assertEquals(SubmitAction.SEND, state.submitAction(false))
        }
    }

    @Test
    fun submitWaitsForDraftAndRuntimeButDoesNotBlockEditing() {
        assertTrue(failed.canSubmitNextTurn)
        assertTrue(failed.copy(busy = true).canSubmitNextTurn)
        listOf(
            failed.copy(composer = failed.composer.copy(failure = "sync")),
            failed.copy(submittingTurn = true),
            failed.copy(composer = failed.composer.copy(uploadingAttachment = true)),
            failed.copy(execution = failed.execution.copy(switchingRuntime = true)),
            failed.copy(loading = true),
            failed.copy(composer = failed.composer.copy(waitingForHistory = true)),
            failed.copy(queue = failed.queue.copy(withdrawSyncing = true)),
            failed.copy(
                composer = failed.composer.copy(attachments = listOf(file.copy(deliveryIssue = "unavailable"))),
            ),
            failed.copy(execution = failed.execution.copy(nextTurn = turn.copy(canStart = false))),
            failed.copy(composer = failed.composer.copy(ready = false)),
        ).forEach {
            assertFalse(it.canSubmitNextTurn)
            assertTrue(it.canEditDraft)
        }
    }

    @Test
    fun queueAndCancellationDependOnCapabilitiesEvenBeforeRunning() {
        val active = failed.copy(
            runState = RunState.RUNNING,
            controls = failed.controls.copy(canSend = false, canQueue = true, canCancel = true),
        )
        assertNull(active.submitAction(false))
        assertEquals(SubmitAction.QUEUE, active.copy(composer = active.composer.copy(attachments = listOf(file))).submitAction(false))
        val early = active.copy(runState = RunState.IDLE, composer = active.composer.copy(draft = "draft"))
        for (state in listOf(early.copy(controls = early.controls.copy(isCompacting = true)), early.copy(queue = early.queue.copy(preparation = preparing)))) {
            assertEquals(SubmitAction.QUEUE, state.submitAction(false))
            assertEquals(SubmitAction.QUEUE, state.copy(controls = state.controls.copy(canCancel = false)).submitAction(false))
        }
        val stopping = active.copy(runState = RunState.STOPPING, composer = active.composer.copy(draft = "keep"))
        assertNull(stopping.submitAction(true))
    }

    @Test
    fun runningDraftUsesQueueByDefaultAndOffersInsertionOnlyWhenAvailable() {
        val active = failed.copy(
            runState = RunState.RUNNING,
            controls = failed.controls.copy(canSend = false, canQueue = true, canSteer = true),
            composer = failed.composer.copy(draft = "next"),
        )
        assertEquals(SubmitAction.QUEUE, active.submitAction(false))
        assertTrue(active.offersInsertion(SubmitAction.QUEUE, true))
        assertFalse(active.copy(controls = active.controls.copy(canSteer = false)).offersInsertion(SubmitAction.QUEUE, true))
        assertFalse(active.offersInsertion(SubmitAction.QUEUE, false))
        assertFalse(active.offersInsertion(SubmitAction.SEND, true))
        assertFalse(active.copy(execution = active.execution.copy(selectedRuntimeId = "other")).offersInsertion(SubmitAction.QUEUE, true))
    }

    @Test
    fun continuingTheTurnNeverResumesOrDuplicatesTheQueue() {
        assertTrue(paused.canResumeQueue)
        val waiting = paused.copy(queue = paused.queue.copy(wait = QueueWait.SUB_AGENTS))
        assertEquals(QueuePause.TURN_FAILED.statusText, waiting.queueRecoveryMessage)
        assertEquals("等待后台任务结束后发送", waiting.copy(queue = waiting.queue.copy(pause = null)).queueRecoveryMessage)
        val sending = paused.copy(
            controls = paused.controls.copy(canCancel = true),
            queue = paused.queue.copy(
                preparation = preparing.copy(isPreparing = false, isDispatching = true),
            ),
        )
        assertFalse(sending.canResumeQueue)
        assertEquals("正在发送排队消息…", sending.queueProgress)
        assertFalse(paused.copy(busy = true).canResumeQueue)
        assertFalse(paused.copy(
            queue = paused.queue.copy(
                messages = listOf(head, head.copy(id = "tail")),
                changesInProgress = setOf("tail"),
            ),
        ).canResumeQueue)
        val rejected = head.copy(operationId = "rejected", editContext = QueuedMessageEditContext(2uL, "current", null, null, null))
        assertTrue(paused.copy(queue = paused.queue.copy(messages = listOf(rejected), pause = QueuePause.SEND_FAILED)).canResumeQueue)
        assertEquals(SubmitAction.RESUME, paused.submitAction(false))
        assertEquals(SubmitAction.SEND, paused.copy(composer = paused.composer.copy(draft = "draft")).submitAction(false))
        assertFalse(paused.copy(controls = paused.controls.copy(controlHandoff = ControlHandoff.RELEASING)).canResumeQueue)
        assertFalse(paused.copy(queue = paused.queue.copy(preparation = preparing)).canResumeQueue)
        assertFalse(paused.copy(
            queue = paused.queue.copy(
                preparation = preparing.copy(isPreparing = false, canRetrySummary = true),
            ),
        ).canResumeQueue)
        val missing = paused.copy(queue = paused.queue.copy(pause = QueuePause.DELIVERY_UNKNOWN, notice = "refresh"))
        assertNull(missing.unconfirmedHead)
        assertFalse(missing.canResumeQueue)
        val locked = head.copy(operationId = "delivery", deliveryLocked = true)
        val native = head.copy(id = "cohub-queued:one")
        val unknown = missing.copy(queue = missing.queue.copy(messages = listOf(native, locked)))
        assertFalse(unknown.copy(queue = unknown.queue.copy(pause = QueuePause.TURN_FAILED)).canResumeQueue)
        assertEquals(locked, unknown.unconfirmedHead)
        assertTrue(unknown.queuePreviewNotice.orEmpty().contains("重复"))
        assertFalse(unknown.canResumeQueue)
        val other = rejected.copy(
            id = "tail",
            actions = localQueueActions(
                2uL,
                moves = listOf(queueMoveReview(0u, 0u, 2uL, enabled = false, reason = "队首发送结果尚未确定，暂不能改变顺序")),
                steerEnabled = false,
                steerReason = "队首发送结果尚未确定，暂不能插入本轮",
            ),
        )
        val menu = queueOptions(unknown, other, 2).associateBy { it.action }
        assertTrue(menu.getValue(QueueAction.STEER).disabledReason != null)
        assertTrue(menu.getValue(QueueAction.MOVE_FIRST).disabledReason != null)
        assertNull(menu.getValue(QueueAction.EDIT).disabledReason)
        val confirming = unknown.copy(queue = unknown.queue.copy(wait = QueueWait.DELIVERY_CONFIRMATION))
        assertTrue(confirming.queuePreviewNotice.orEmpty().contains("确认"))
        assertNull(confirming.unconfirmedHead)
        assertFalse(confirming.canResumeQueue)
    }
}
