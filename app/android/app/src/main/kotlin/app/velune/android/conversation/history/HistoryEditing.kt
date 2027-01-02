package app.velune.android

import kotlinx.coroutines.flow.map
import app.velune.bindings.application.ComposerSubmissionStatus
import app.velune.bindings.application.FirstTurnOutcome
import app.velune.bindings.conversation.EditPlacement
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.BindingException
import app.velune.bindings.EditedTargetOutcome
import app.velune.bindings.conversation.TurnSettings
import app.velune.bindings.conversation.resolveMessageIdentity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withTimeoutOrNull

internal suspend fun ConversationModel.reviewHistoryEdit(messageId: String, refresh: Boolean): HistoryEditReview {
    val before = snapshot
    var reviewed = if (refresh && before != null) {
        val result = io(NativeOperation.CONVERSATION_READ) {
            it.openConversation(before.conversation.runtimeId, before.conversation.id)
        }
        val latest = checkNotNull(result.snapshot) { L10n.text("设备没有返回最新历史") }
        apply(result, before)
        latest
    } else {
        checkNotNull(before) { L10n.text("暂时无法读取会话，请重试") }
    }
    if (reviewed.actions.inputAccess == InputAccess.CHECKING_CONTROL) {
        val id = reviewed.conversation.id
        requestTranscriptRefresh()
        val settled = withTimeoutOrNull(30_000L) {
            mutableState.first { state ->
                val current = snapshot
                state.transcript.disconnected || state.transcript.accessBlock != null ||
                    current?.conversation?.id == id && current.actions.inputAccess != InputAccess.CHECKING_CONTROL
            }
        }
        val current = snapshot
        check(settled != null && current?.conversation?.id == id &&
            current.actions.inputAccess != InputAccess.CHECKING_CONTROL) {
            settled?.transcript?.accessBlock?.label ?: L10n.text("暂未确认会话控制权，请重试")
        }
        reviewed = current
    }
    val id = resolveMessageIdentity(
        resolveMessageIdentity(messageId, before?.messageIdentityConfirmations.orEmpty()),
        reviewed.messageIdentityConfirmations,
    )
    val followUp = reviewed.followUp
    val turn = reviewed.transcriptTurns.firstOrNull { it.userMessageId == id }
        ?: reviewed.transcriptTurns.firstOrNull { it.segments.any { segment -> id in segment.workMessageIds } }
    val message = if (reviewed === snapshot) transcript.message(id)
        else reviewed.messages.firstOrNull { it.id == id }
    return HistoryEditReview(
        message, followUp.editable.firstOrNull { it.messageId == id },
        followUp.editUnavailableReason, followUp.editInPlaceUnavailableReason, reviewed.contextRuntimeId, turn?.settings,
    )
}

private suspend fun ConversationModel.historyEditOptions(runtime: String, settings: TurnSettings?): HistoryEditOptions =
    historyEditor.options(checkNotNull(snapshot) { L10n.text("原会话尚未就绪，请重试") }, runtime, settings)

internal fun ConversationModel.historyEditActions(open: (ConversationTarget.Existing) -> Unit) = HistoryEditActions(
    review = ::reviewHistoryEdit,
    executionOptions = ::historyEditOptions,
    refreshCatalog = { options, mode ->
        historyEditor.refreshCatalog(checkNotNull(snapshot), options, mode)
    },
    catalogChanges = hub.requests.dataChanges(peer, app.velune.bindings.application.DataTopic.RUNTIME_MODELS).map { Unit },
    readAttachment = { review, index ->
        val current = checkNotNull(snapshot) { L10n.text("原会话尚未就绪，请重试") }
        historyEditor.readAttachment(current, review, index)
    },
    submit = { submission, done -> editMessage(submission, done, open) },
)

private fun ConversationModel.editMessage(
    submission: HistoryEditSubmission,
    done: (HistoryEditResult) -> Unit,
    open: (ConversationTarget.Existing) -> Unit,
) = act(onFailure = { done(HistoryEditResult.Failed(it)) }) {
    val current = checkNotNull(snapshot) { L10n.text("原会话尚未就绪，请重试") }
    val placement = submission.placement
    val id = resolveMessageIdentity(submission.messageId, current.messageIdentityConfirmations)
    val latest = current.followUp.editable.firstOrNull { it.messageId == id }
    if (latest == null || placement == EditPlacement.IN_PLACE && !latest.inPlace) {
        done(HistoryEditResult.HistoryChanged)
        return@act
    }
    val submissionId = newComposerSubmissionId()
    val problem = hub.problems.begin("history_edit_target", "同步执行配置", ProblemLocation(peer, current.conversation.id), submissionId)
    val (edited, target) = try {
        composer.beginHistoryDelivery(submissionId)
        historyEditor.edit(current, submission, submissionId)
    } catch (error: CancellationException) {
        throw error
    } catch (error: Exception) {
        val receipt = try {
            composer.querySubmission(submissionId)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            null
        }
        when {
            error.historyEditFailureCode() == "edit_history_changed" -> done(HistoryEditResult.HistoryChanged)
            receipt?.status == ComposerSubmissionStatus.ACCEPTED -> done(HistoryEditResult.Applied())
            receipt?.status != ComposerSubmissionStatus.NOT_SENT -> done(HistoryEditResult.Unconfirmed)
            else -> throw error
        }
        return@act
    } finally {
        composer.completeSubmissionAttempt(submissionId)
    }
    val result = edited.result
    onListChanged()
    when (val outcome = edited.outcome) {
        is FirstTurnOutcome.Unknown -> {
            if (result.snapshot != null && placement != EditPlacement.FORK) apply(result, current)
            done(HistoryEditResult.Unconfirmed)
            return@act
        }
        is FirstTurnOutcome.NotSent -> {
            if (result.snapshot != null && placement != EditPlacement.FORK) apply(result, current)
            done(HistoryEditResult.Failed(L10n.diagnostic(outcome.failure.message)))
            return@act
        }
        is FirstTurnOutcome.Sent, is FirstTurnOutcome.Accepted -> Unit
    }
    val sync = edited.target
    when (val outcome = sync?.outcome) {
        is EditedTargetOutcome.Saved -> if (placement == EditPlacement.IN_PLACE) {
            outcome.update.state?.let { composer.acceptEditedTarget(it) }
        }
        is EditedTargetOutcome.Pending -> {
            val attempt = problem?.withConversation(sync.conversationId)
            hub.pendingEditedTargets[peer to sync.conversationId] = PendingEditedTarget(target, attempt)
            hub.problems.fail(attempt, IllegalStateException(L10n.text("编辑已发送，执行配置暂未同步：{value}", outcome.detail)))
        }
        null -> Unit
    }
    if (placement == EditPlacement.FORK) {
        done(HistoryEditResult.Applied())
        result.snapshot?.let { created ->
            open(ConversationTarget.Existing(created.conversation.runtimeId, created.conversation.id, created.conversation.title.localizedText))
        }
    } else {
        apply(result, current)
        val replacement = result.submittedMessageId ?: result.snapshot?.messageIds?.lastOrNull { id ->
            transcript.message(id)?.role == MessageRole.USER
        }
        done(HistoryEditResult.Applied(replacement))
    }
}

internal fun ConversationModel.forkConversation(
    userMessageId: String,
    onForked: (ConversationTarget.Existing) -> Unit,
    complete: (Boolean) -> Unit = {},
) = act {
    var forked = false
    try {
        val current = snapshot ?: return@act
        val result = io(NativeOperation.CONVERSATION_WRITE) {
            it.forkConversation(current.conversation.runtimeId, current.conversation.id, userMessageId)
        }
        result.snapshot?.let { created ->
            forked = true
            onListChanged()
            onForked(ConversationTarget.Existing(created.conversation.runtimeId, created.conversation.id, created.conversation.title.localizedText))
        }
    } finally {
        complete(forked)
    }
}
