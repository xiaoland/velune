package app.velune.android

import app.velune.bindings.application.Command
import app.velune.bindings.conversation.ControlHandoff
import app.velune.bindings.conversation.RuntimeInteractionReply
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

internal fun ConversationModel.dismissFailure(id: String) = act {
    val current = snapshot ?: return@act
    if (current.followUp.failureNotice?.id != id) return@act
    io(NativeOperation.CONVERSATION_WRITE) {
        it.dismissConversationFailure(current.contextRuntimeId, current.conversation.id, id)
    }
    requestTranscriptRefresh()
}

internal fun ConversationModel.stopSubAgents() {
    if (mutableState.value.collaboration.stoppingSubAgents) return
    mutableState.update { it.copy(collaboration = it.collaboration.copy(stoppingSubAgents = true, failure = null)) }
    act(onFailure = { failure ->
        mutableState.update { it.copy(collaboration = it.collaboration.copy(failure = L10n.text("无法停止子代理：{value}", failure))) }
    }) {
        try {
            val current = snapshot ?: return@act
            if (!current.followUp.canStopSubAgents) return@act
            receiveTranscript { io(NativeOperation.CANCEL, "subagents:${current.contextRuntimeId}") { it.stopSubAgents(current.contextRuntimeId, current.conversation.id) } }
        } finally {
            mutableState.update { it.copy(collaboration = it.collaboration.copy(stoppingSubAgents = false)) }
        }
    }
}

internal suspend fun ConversationModel.findLinkedConversation(conversationId: String): ConversationTarget.Existing {
    val conversation = io(NativeOperation.CONVERSATION_READ) { it.findConversation(conversationId) }?.conversation
        ?: error(L10n.text("设备上找不到此会话"))
    return ConversationTarget.Existing(conversation.runtimeId, conversation.id, conversation.title.localizedText)
}

internal fun ConversationModel.resumeTurn() {
    val current = snapshot ?: return
    val state = mutableState.value
    val next = state.execution.nextTurn ?: return
    if (!state.canSubmitNextTurn || !current.followUp.canResume || next.runtimeId != current.contextRuntimeId) return
    val recovering = conversationRunNotice(state) is ConversationRunNotice.Recovering
    if (state.submitAction(recovering) != SubmitAction.RESUME || !hub.canSubmitTurn()) return
    val choice = state.execution.explicitTurnChoice
    act(submittingFollowUp = FollowUpSubmission.RESUME, turnSubmission = true) {
        receiveTranscript {
            io(NativeOperation.SEND, "resume:${current.contextRuntimeId}") {
                it.resumeTurn(current.contextRuntimeId, current.conversation.id, next.deliveryModel, choice?.effort, choice?.permissionMode)
            }
        }
    }
}

internal fun ConversationModel.compact() {
    val current = snapshot ?: return
    if (!current.followUp.canCompact) return
    val selection = state.value.execution.selection
    // A stop or interaction reply can release the work blocking compaction.
    scope.launch {
        try {
            receiveTranscript { io(NativeOperation.COMPACT, "compact:${current.contextRuntimeId}") { it.compactConversation(current.contextRuntimeId, current.conversation.id, selection) } }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            mutableState.update { it.copy(failure = error.describe()) }
        } finally {
            requestTranscriptRefresh()
        }
    }
}

internal fun ConversationModel.stop(target: String) {
    val current = snapshot ?: return
    if (current.stopTarget != target || mutableState.value.pendingStop == target) return
    if (deferSubmission()) {
        enqueueLocal(Command.CancelObservedTurn(current.contextRuntimeId, current.conversation.id, target), stop = target)
        return
    }
    mutableState.update { it.copy(pendingStop = target) }
    act {
        try {
            receiveTranscript {
                io(NativeOperation.CANCEL, "turn:${current.contextRuntimeId}:$target") { it.cancelObservedTurn(current.contextRuntimeId, current.conversation.id, target) }
            }
        } finally {
            mutableState.update { if (it.pendingStop == target) it.copy(pendingStop = null) else it }
        }
    }
}

internal fun ConversationModel.setConversationHandoff(release: Boolean) = act {
    val current = snapshot ?: return@act
    val handoff = mutableState.value.controls.controlHandoff
    val available = if (release) handoff == ControlHandoff.CAN_RELEASE else handoff == ControlHandoff.RELEASING || handoff == ControlHandoff.RELEASED
    if (!available) return@act
    receiveTranscript { io(NativeOperation.CONVERSATION_WRITE) { it.setConversationHandoff(current.contextRuntimeId, current.conversation.id, release) } }
}

internal fun ConversationModel.reply(interactionId: String, reply: RuntimeInteractionReply) {
    val current = snapshot ?: return
    if (mutableState.value.replyingInteractionId == interactionId ||
        current.followUp.interactionReplies.none { it.interactionId == interactionId && it.allowed }) return
    mutableState.update { it.copy(replyingInteractionId = interactionId) }
    act(submittingFollowUp = FollowUpSubmission.REPLY) {
        try {
            receiveTranscript { io(NativeOperation.REPLY, "interaction:$interactionId") { it.replyRuntimeInteraction(current.contextRuntimeId, current.conversation.id, interactionId, reply) } }
        } finally {
            mutableState.update { state ->
                if (state.replyingInteractionId == interactionId) state.copy(replyingInteractionId = null) else state
            }
        }
    }
}
