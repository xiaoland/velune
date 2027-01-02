package app.velune.android

import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.conversation.QueuedMessage
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

internal fun ConversationModel.resumeQueue() {
    val current = snapshot ?: return
    if (!mutableState.value.canResumeQueue || !hub.canSubmitTurn()) return
    act(submittingFollowUp = FollowUpSubmission.RESUME_QUEUE) {
        receiveTranscript {
            io(NativeOperation.SEND) {
                it.sendQueue(current.contextRuntimeId, current.conversation.id, SendQueueOperation.Resume, null)
            }
        }
        mutableState.updateQueue { it.copy(notice = null) }
    }
}

internal fun ConversationModel.changeQueued(id: String, operation: SendQueueOperation, done: (QueueResult) -> Unit) {
    val current = snapshot
    if (current == null) {
        val detail = L10n.text("会话尚未就绪")
        mutableState.updateQueue { it.copy(notice = detail) }
        return done(QueueResult.Failed(detail))
    }
    if (id in mutableState.value.queue.changesInProgress) {
        val detail = L10n.text("正在更新排队消息…")
        mutableState.updateQueue { it.copy(notice = detail) }
        return done(QueueResult.Failed(detail))
    }
    mutableState.updateQueue {
        it.copy(
            changesInProgress = it.changesInProgress + id,
            notice = it.notice.takeIf { _ -> it.changesInProgress.isNotEmpty() || it.pause != null },
        )
    }
    scope.launch {
        try {
            val submit: suspend () -> SnapshotResult = {
                io(NativeOperation.CONVERSATION_WRITE) {
                    it.sendQueue(current.contextRuntimeId, current.conversation.id, operation)
                }
            }
            val outcome = receiveQueueChange(
                send = { if (operation is SendQueueOperation.Withdraw) composer.withdrawQueued(submit) else submit() },
                install = { result -> result?.let { apply(it, current) } },
            )
            val notice = when (outcome) {
                is QueueResult.Conflict -> {
                    refreshQueueProjection()
                    outcome.detail
                }
                QueueResult.Unconfirmed -> {
                    refreshQueueProjection()
                    if (operation is SendQueueOperation.Steer) L10n.text("插入结果待确认，请在正文和队列中核对")
                    else L10n.text("排队操作结果待确认，请核对队列")
                }
                is QueueResult.Failed -> outcome.detail
                QueueResult.Applied -> {
                    if (operation is SendQueueOperation.Withdraw) composer.synchronizeComposer()
                    requestTranscriptRefresh()
                    mutableState.value.queue.notice
                }
            }
            mutableState.updateQueue { it.copy(notice = notice) }
            done(outcome)
        } finally {
            mutableState.updateQueue { it.copy(changesInProgress = it.changesInProgress - id) }
        }
    }
}

internal fun ConversationModel.resolveQueuedDelivery(item: QueuedMessage, retry: Boolean) {
    val review = if (retry) item.actions.retryUnknown else item.actions.discardUnknown
    val operationId = review.operationId
    if (operationId == null) {
        mutableState.updateQueue { it.copy(notice = L10n.text("此操作当前不可用")) }
        return
    }
    val operation = if (retry) SendQueueOperation.RetryUnknown(item.id, operationId)
        else SendQueueOperation.DiscardUnknown(item.id, operationId)
    changeQueued(item.id, operation) {}
}

internal suspend fun ConversationModel.queueExecutionOptions(runtime: String): HistoryEditOptions =
    checkNotNull(snapshot) { L10n.text("会话尚未就绪") }.let { current ->
        historyEditor.refreshCatalog(current, historyEditor.options(current, runtime, null), app.velune.bindings.application.RuntimeModelReadMode.AUTOMATIC)
    }

internal suspend fun ConversationModel.uploadQueuedAttachment(name: String, bytes: ByteArray) =
    io(NativeOperation.CONVERSATION_WRITE) { it.uploadComposerAttachment(name, bytes) }
