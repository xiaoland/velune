package app.velune.android

import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.identifyRuntimeModel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import app.velune.bindings.BindingException
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.QueueWait
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.QueuedMessageActionReview
import app.velune.bindings.conversation.QueuedMessageEditContext
import app.velune.bindings.conversation.QueuedMessageMoveReview
import kotlinx.coroutines.CancellationException

class QueueActions(
    val submit: (String, SendQueueOperation, (QueueResult) -> Unit) -> Unit = { _, _, done ->
        done(QueueResult.Failed(L10n.text("排队操作暂不可用")))
    },
    val executionOptions: suspend (String) -> HistoryEditOptions = { error(L10n.text("执行配置暂不可用")) },
    val upload: suspend (String, ByteArray) -> ComposerAttachment = { _, _ -> error(L10n.text("附件上传暂不可用")) },
    val refreshCatalog: suspend (HistoryEditOptions, RuntimeModelReadMode) -> HistoryEditOptions = { options, _ -> options },
    val catalogChanges: Flow<Unit> = emptyFlow(),
)

sealed interface QueueResult {
    data object Applied : QueueResult
    data class Conflict(val detail: String) : QueueResult
    data object Unconfirmed : QueueResult
    data class Failed(val detail: String) : QueueResult
}

internal val Throwable.queueFailureCode: String?
    get() = (this as? BindingException.Diagnostic)?.code

internal suspend fun receiveQueueChange(
    send: suspend () -> SnapshotResult?,
    install: (SnapshotResult?) -> Unit,
): QueueResult = try {
    install(send())
    QueueResult.Applied
} catch (error: CancellationException) {
    throw error
} catch (error: Exception) {
    when {
        error.queueFailureCode == "message_delivery_accepted" -> {
            install(null)
            QueueResult.Applied
        }
        error.queueFailureCode == "queued_message_changed" -> QueueResult.Conflict(error.describe())
        (error as? BindingException.Diagnostic)?.failureClass == FailureClass.OUTCOME_UNKNOWN -> QueueResult.Unconfirmed
        else -> QueueResult.Failed(error.describe())
    }
}

internal enum class QueueAction(private val source: String) {
    STEER("插入本轮"),
    EDIT("编辑"),
    WITHDRAW("撤回到输入框"),
    MOVE_FIRST("移到最前"),
    REMOVE("删除");

    val label: String get() = L10n.text(source)
}

internal data class QueueMenuOption(val action: QueueAction, val disabledReason: String? = null)

internal val QueuePause.statusText: String
    get() = when (this) {
        QueuePause.TURN_STOPPED -> L10n.text("上一轮已停止，暂停发送")
        QueuePause.TURN_FAILED -> L10n.text("上一轮执行失败，暂停发送")
        QueuePause.SEND_FAILED -> L10n.text("第一条排队消息未能发出，暂停发送")
        QueuePause.DELIVERY_UNKNOWN -> L10n.text("排队消息的发送结果未知，再次发送可能产生重复消息")
    }

internal val ConversationState.unconfirmedHead: QueuedMessage?
    // Native entries can precede the local queue in the combined list.
    get() = if (queue.pause == QueuePause.DELIVERY_UNKNOWN && queue.wait != QueueWait.DELIVERY_CONFIRMATION) {
        queue.messages.firstOrNull { it.deliveryLocked }
    } else null

internal val ConversationState.queueProgress: String?
    get() = when {
        queue.preparation?.isDispatching == true -> L10n.text("正在发送排队消息…")
        queue.preparation?.isPreparing == true -> L10n.text("正在准备上下文…")
        controls.isCompacting -> L10n.text("正在压缩上下文…")
        else -> null
    }

internal val ConversationState.queueRecoveryMessage: String?
    get() = when {
        controls.externalController != null -> L10n.text("等待 {value} 执行", L10n.text(controls.externalController.name))
        queue.wait == QueueWait.DELIVERY_CONFIRMATION -> L10n.text("正在确认排队消息的发送结果")
        queue.pause == QueuePause.DELIVERY_UNKNOWN -> QueuePause.DELIVERY_UNKNOWN.statusText
        queue.preparation?.canRetrySummary == true -> L10n.text("压缩未完成，消息已保留。请在执行设备上重试压缩。")
        queueProgress != null -> null
        queue.pause != null -> if (running) L10n.text("当前执行结束后可发送排队消息。") else queue.pause.statusText
        queue.notice != null -> null
        queue.wait == QueueWait.CONTROL -> L10n.text("等待会话控制权")
        queue.wait == QueueWait.SUB_AGENTS -> L10n.text("等待后台任务结束后发送")
        else -> null
    }

// The sheet always gives the full reason. Avoid repeating the turn error or control notice above the editor.
internal val ConversationState.queuePreviewNotice: String?
    get() = when {
        queue.wait == QueueWait.CONTROL && !controls.acceptsInput && queue.pause == null -> null
        queue.awaitingResume && !running && (queue.pause == QueuePause.TURN_STOPPED ||
            queue.pause == QueuePause.TURN_FAILED && controls.failureNotice != null) -> null
        else -> queueRecoveryMessage
    }

internal fun ConversationState.queuedExecutionDiffers(context: QueuedMessageEditContext): Boolean {
    val current = execution.nextTurn ?: return context.runtimeId != execution.selectedRuntimeId
    val model = if (context.selection == null) current.choice.model else current.model
    return context.runtimeId != current.runtimeId || identifyRuntimeModel(context.selection, current.models) != model
}

private fun disabledReason(review: QueuedMessageActionReview): String? =
    if (review.enabled) null else review.disabledReason?.let { L10n.text(it) } ?: L10n.text("此操作当前不可用")

private fun disabledReason(review: QueuedMessageMoveReview): String? =
    if (review.enabled) null else review.disabledReason?.let { L10n.text(it) } ?: L10n.text("此操作当前不可用")

internal fun queueOptions(state: ConversationState, message: QueuedMessage, index: Int): List<QueueMenuOption> {
    if (state.controls.externalController != null) return emptyList()
    return buildList {
        add(QueueMenuOption(QueueAction.STEER, disabledReason(message.actions.steer)))
        add(QueueMenuOption(QueueAction.EDIT, disabledReason(message.actions.edit)))
        val withdrawReason = if (state.queue.withdrawSyncing) L10n.text("正在恢复撤回的草稿") else disabledReason(message.actions.withdraw)
        add(QueueMenuOption(QueueAction.WITHDRAW, withdrawReason))
        message.actions.moves.firstOrNull { it.operationIndex == 0u }?.let { move ->
            add(QueueMenuOption(QueueAction.MOVE_FIRST, disabledReason(move)))
        }
        add(QueueMenuOption(QueueAction.REMOVE, disabledReason(message.actions.remove)))
    }
}

internal val queueOrderChangedNotice: String get() = L10n.text("队列顺序已变化，请核对最新队列。")
internal val queueRemovalChangedNotice: String get() = L10n.text("这条消息的正文、附件或版本已变化，请重新核对队列。")

internal fun ConversationState.canConfirmQueueRemoval(reviewed: QueuedMessage): Boolean {
    val current = queue.messages.firstOrNull { it.id == reviewed.id } ?: return true
    return current.text == reviewed.text && current.attachments == reviewed.attachments &&
        current.editContext?.revision == reviewed.editContext?.revision
}

internal fun QueuedMessage.moveCommand(to: Int): SendQueueOperation.Move? {
    val move = actions.moves.firstOrNull { it.rowIndex == to.toUInt() } ?: return null
    return SendQueueOperation.Move(id, move.operationIndex, move.expectedRevision)
}

internal fun QueueAction.commandFor(message: QueuedMessage): SendQueueOperation? = when (this) {
    QueueAction.STEER -> SendQueueOperation.Steer(message.id, message.actions.steer.expectedRevision)
    QueueAction.WITHDRAW -> message.actions.withdraw.expectedRevision?.let {
        SendQueueOperation.Withdraw(message.id, it)
    }
    QueueAction.MOVE_FIRST -> message.actions.moves.firstOrNull { it.operationIndex == 0u }?.let {
        SendQueueOperation.Move(message.id, it.operationIndex, it.expectedRevision)
    }
    QueueAction.REMOVE -> SendQueueOperation.Remove(message.id, message.actions.remove.expectedRevision)
    QueueAction.EDIT -> null
}
