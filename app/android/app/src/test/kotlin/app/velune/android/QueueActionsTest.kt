package app.velune.android

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd

import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerDraftAction
import app.velune.bindings.application.ComposerDraftEntry
import app.velune.bindings.application.ComposerDraftSource
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.QueuedMessageEditContext
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class QueueActionsTest {
    private val message = QueuedMessage(
        "queued", text = "下一轮检查", attachments = listOf("/fixture/notes.txt"),
        editContext = QueuedMessageEditContext(42uL, "runtime", null, "medium", null),
        actions = localQueueActions(42uL, listOf(queueMoveReview(0u, 0u, 42uL))),
    )
    private val state = ConversationState(contextRuntimeId = "runtime")

    @Test
    fun commandsUseTheDisplayedRevision() {
        val id = message.id
        assertEquals(SendQueueOperation.Steer(id, 42uL), QueueAction.STEER.commandFor(message))
        assertEquals(SendQueueOperation.Withdraw(id, 42uL), QueueAction.WITHDRAW.commandFor(message))
        assertEquals(SendQueueOperation.Move(id, 0u, 42uL), QueueAction.MOVE_FIRST.commandFor(message))
        assertEquals(SendQueueOperation.Remove(id, 42uL), QueueAction.REMOVE.commandFor(message))
        val native = message.copy(
            editContext = null,
            actions = message.actions.copy(remove = queueActionReview(true)),
        )
        assertEquals(SendQueueOperation.Remove(id, null), QueueAction.REMOVE.commandFor(native))
    }

    @Test
    fun confirmationReconfirmsOnlyChangedContentOrVersion() {
        val reviewing = state.copy(queue = state.queue.copy(messages = listOf(message)))
        assertTrue(reviewing.canConfirmQueueRemoval(message))
        assertTrue(state.canConfirmQueueRemoval(message))
        assertFalse(reviewing.canConfirmQueueRemoval(message.copy(editContext = message.editContext?.copy(revision = 41uL))))
        assertFalse(reviewing.canConfirmQueueRemoval(message.copy(text = "其他内容")))
        assertFalse(reviewing.canConfirmQueueRemoval(message.copy(attachments = listOf("/fixture/other.txt"))))
        assertTrue(reviewing.copy(queue = reviewing.queue.copy(changesInProgress = setOf(message.id))).canConfirmQueueRemoval(message))
        val legacy = message.copy(editContext = null)
        assertFalse(state.copy(queue = state.queue.copy(messages = listOf(legacy.copy(text = "其他内容")))).canConfirmQueueRemoval(legacy))
        assertTrue(state.copy(queue = state.queue.copy(messages = listOf(legacy.copy(operationId = "dispatched")))).canConfirmQueueRemoval(legacy))
    }

    @Test
    fun removalConfirmationIgnoresActionOnlyChanges() {
        val changedActions = message.copy(actions = message.actions.copy(
            remove = queueActionReview(false, 42uL, reason = "核心稍后改为不可删除"),
        ))
        val current = state.copy(queue = state.queue.copy(messages = listOf(changedActions)))
        assertTrue(current.canConfirmQueueRemoval(message))
    }

    @Test
    fun moveDoesNotRejudgeEligibilityAfterTheReviewedDragStarts() {
        val target = queueMoveReview(1u, 0u, 42uL)
        val moving = message.copy(actions = localQueueActions(42uL, listOf(target)))
        val changedActions = moving.copy(actions = moving.actions.copy(
            moves = listOf(target.copy(enabled = false, disabledReason = "核心稍后改为不可移动")),
        ))
        val queue = SendQueueState(messages = listOf(changedActions, message.copy(id = "other")))
        assertEquals(SendQueueOperation.Move(moving.id, 0u, 42uL), queue.move(0, 1))
    }

    @Test
    fun coreRejectionReasonRemainsAvailableForDisplay() = runBlocking {
        assertEquals(QueueResult.Failed("接续准备期间不能插入消息"), receiveQueueChange(
            send = { throw bindingFailureFixture(
                "接续准备期间不能插入消息", "invalid", "application", FailureClass.DEFECT,
            ) },
            install = { error("a rejected operation must not install a receipt") },
        ))
    }

    @Test
    fun closingAnEditedQueueItemProtectsTextFilesAndExecutionChoices() {
        val draft = QueuedEditDraft(message)
        assertFalse(draft.hasChanges)
        draft.input.setTextAndPlaceCursorAtEnd("修订中")
        assertTrue(draft.hasChanges)
        draft.input.setTextAndPlaceCursorAtEnd(message.text)
        draft.retained.value = emptyList()
        assertTrue(draft.hasChanges)
        draft.retained.value = listOf(0)
        draft.uploading.value = true
        assertTrue(draft.hasChanges)
        draft.uploading.value = false
        draft.added.value = listOf(ComposerAttachment("file", "附件", 5uL))
        assertTrue(draft.hasChanges)
        draft.added.value = emptyList()
        draft.runtime.value = "other"
        assertTrue(draft.hasChanges)
        draft.runtime.value = draft.original.runtimeId
        assertFalse(draft.hasChanges)
        draft.choices[draft.original.runtimeId] = draft.initialChoice.copy(effort = "high")
        assertTrue(draft.hasChanges)
        draft.choices[draft.original.runtimeId] = draft.initialChoice
        assertFalse(draft.hasChanges)
    }

    @Test
    fun capabilitiesComeFromTheCoreReviewForEachAction() {
        val options = queueOptions(state, message, 1)
        assertEquals(QueueAction.entries, options.map { it.action })
        assertTrue(options.all { it.disabledReason == null })
        assertFalse(queueOptions(state, message.copy(actions = message.actions.copy(moves = emptyList())), 0)
            .any { it.action == QueueAction.MOVE_FIRST })

        val nativeUnsupported = message.copy(
            actions = message.actions.copy(
                steer = queueActionReview(false, 42uL, reason = "此运行时不支持插入消息"),
            ),
        )
        val unsupported = queueOptions(state, nativeUnsupported, 1).associateBy { it.action }
        assertEquals("此运行时不支持插入消息", unsupported[QueueAction.STEER]?.disabledReason)
        assertNull(unsupported[QueueAction.WITHDRAW]?.disabledReason)
        assertNull(unsupported[QueueAction.EDIT]?.disabledReason)
        assertNull(unsupported[QueueAction.REMOVE]?.disabledReason)
        assertNull(unsupported[QueueAction.MOVE_FIRST]?.disabledReason)
    }

    @Test
    fun draggingUsesTheReviewedRowsAndOperationIndices() {
        val native = message.copy(id = "steer", editContext = null, pendingSteer = true,
            actions = message.actions.copy(moves = emptyList()))
        val locked = message.copy(id = "locked", editContext = null, operationId = "delivery", deliveryLocked = true,
            actions = message.actions.copy(moves = emptyList()))
        val moving = message.copy(actions = localQueueActions(42uL, listOf(queueMoveReview(3u, 2u, 42uL))))
        val other = message.copy(id = "other", actions = localQueueActions(42uL, listOf(queueMoveReview(2u, 1u, 42uL))))
        val queue = SendQueueState(messages = listOf(native, locked, moving, other))
        assertEquals(2..3, queue.reorderable)
        assertNull(queue.move(0, 3))
        assertNull(queue.move(1, 2))
        assertNull(queue.move(2, 1))
        assertEquals(SendQueueOperation.Move(other.id, 1u, 42uL), queue.move(3, 2))
        assertEquals(SendQueueOperation.Move(moving.id, 2u, 42uL), queue.move(2, 3))
        assertNull(queue.copy(changesInProgress = setOf(other.id)).move(2, 3))
        val front = queueMoveReview(1u, 0u, 42uL)
        val readyOther = other.copy(actions = localQueueActions(42uL, listOf(front)))
        val ready = queue.copy(messages = listOf(native, moving, readyOther))
        assertEquals(SendQueueOperation.Move(readyOther.id, 0u, 42uL), ready.move(2, 1))
        assertFalse(queueOptions(state.copy(queue = ready), moving, 1).any { it.action == QueueAction.MOVE_FIRST })
        assertEquals(1, draggedSlot(1, -120f, listOf(0, 80, 90)))
    }

    @Test
    fun pendingSteerUsesTheCoreReviewInsteadOfReinferringAvailability() {
        val pending = message.copy(
            editContext = null, pendingSteer = true,
            actions = message.actions.copy(
                steer = queueActionReview(false, reason = "已安排插入本轮，正在等待当前工具调用结束"),
                moves = emptyList(),
            ),
        )
        val options = queueOptions(state.copy(controls = state.controls.copy(canSteer = true)), pending, 0).associateBy { it.action }
        assertEquals("已安排插入本轮，正在等待当前工具调用结束", options.getValue(QueueAction.STEER).disabledReason)
        assertNull(options.getValue(QueueAction.REMOVE).disabledReason)
    }

    @Test
    fun successfulChangeAppliesTheReturnedReceiptOnce() = runBlocking {
        val installed = mutableListOf<SnapshotResult?>()
        val result = receiveQueueChange(
            send = { SnapshotResult(null, submittedMessageId = "accepted") },
            install = { installed += it },
        )
        assertEquals(QueueResult.Applied, result)
        assertEquals("accepted", installed.single()?.submittedMessageId)
    }

    @Test
    fun acceptedChangeWithFailedRefreshClearsTheReceiptWithoutResending() = runBlocking {
        var attempts = 0
        val installed = mutableListOf<SnapshotResult?>()
        val result = receiveQueueChange(
            send = {
                attempts++
                throw bindingFailureFixture(
                    "刷新失败", "message_delivery_accepted", "application", FailureClass.UNAVAILABLE,
                )
            },
            install = { installed += it },
        )
        assertEquals(QueueResult.Applied, result)
        assertEquals(1, attempts)
        assertNull(installed.single())
    }

    @Test
    fun rejectedChangesDistinguishAConflictFromAnUnsupportedAction() = runBlocking {
        assertEquals(QueueResult.Conflict("排队消息已变化"), receiveQueueChange(
            send = { throw bindingFailureFixture(
                "排队消息已变化", "queued_message_changed", "application", FailureClass.STALE, operationId = "conflict",
            ) },
            install = { error("conflict installed a receipt") },
        ))
        assertEquals(QueueResult.Failed("执行端不支持此操作"), receiveQueueChange(
            send = { throw bindingFailureFixture("执行端不支持此操作", "unsupported", "application", FailureClass.UNSUPPORTED) },
            install = { error("unsupported operation installed a receipt") },
        ))
    }

    @Test
    fun anUnconfirmedInsertDoesNotInstallAPartialResult() = runBlocking {
        val outcome = receiveQueueChange(
            send = { throw bindingFailureFixture(
                "插入未确认", "runtime_operation_indeterminate", "application", FailureClass.OUTCOME_UNKNOWN, operationId = "steer",
            ) },
            install = { error("unconfirmed operation installed a receipt") },
        )
        assertEquals(QueueResult.Unconfirmed, outcome)
    }

    @Test
    fun withdrawInstallsSharedInputAndPreservesExistingTextAndFiles() {
        val oldAttachment = ComposerAttachment("old", "保留.txt", 16uL)
        val old = state.copy(
            composer = state.composer.copy(draft = "尚未发送", attachments = listOf(oldAttachment)),
            queue = state.queue.copy(withdrawSyncing = true),
        )
        val withdrawn = ComposerInputContent("撤回的内容", listOf(ComposerAttachment("new", "说明.txt", 32uL)))

        val retained = ComposerDraftEntry("old-input", ComposerContextKey.Conversation("test", "queue"), ComposerDraftSource.RETAINED, null, null, old.composer.draft, 1L, ComposerDraftAction.BindInput("old-input"))
        val restored = old.installWithdrawnDraft(withdrawn, listOf(retained))
        assertEquals(withdrawn.text, restored.composer.draft)
        assertEquals(withdrawn.attachments, restored.composer.attachments)
        assertEquals(listOf(retained), restored.composer.drafts)
        assertEquals(QueueWithdrawal(1L, retainedPreviousInput = true), restored.queue.withdrawal)
        assertFalse(restored.queue.withdrawSyncing)
        assertEquals(QueueWithdrawal(1L, retainedPreviousInput = false), state.installWithdrawnDraft(withdrawn, emptyList()).queue.withdrawal)
    }
}
