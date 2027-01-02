package app.velune.android

import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.ExternalController
import app.velune.bindings.conversation.InputAccess
import kotlinx.coroutines.flow.update

data class TakeoverRequest(val runtimeId: String, val conversationId: String, val owner: ExternalController)
data class TakeoverFailure(val request: TakeoverRequest, val message: String)

internal val ConversationState.ownerRequest: TakeoverRequest?
    get() = controls.externalController?.let { owner ->
        conversation?.let { TakeoverRequest(contextRuntimeId, it.id, owner) }
    }

internal val ConversationState.displayOwnerRequest: TakeoverRequest?
    get() = takeoverPending?.takeIf {
        it.conversationId == conversation?.id && it.runtimeId == contextRuntimeId
    } ?: ownerRequest

internal val ConversationState.takeoverRequest: TakeoverRequest?
    get() = ownerRequest?.takeIf { it.owner.takeover.method != null }

internal val ConversationState.currentTakeoverFailure: String?
    get() = takeoverFailure?.takeIf { it.request == ownerRequest }?.message

internal fun ConversationModel.takeover(request: TakeoverRequest) {
    if (state.value.takeoverRequest != request || state.value.takeoverPending != null || state.value.busy) return
    val method = request.owner.takeover.method ?: return
    mutableState.update { it.copy(takeoverPending = request, takeoverFailure = null) }
    act(onFailure = { failure ->
        mutableState.update { it.copy(takeoverFailure = TakeoverFailure(request, failure)) }
    }) {
        try {
            if (state.value.takeoverRequest != request) return@act
            receiveTranscript {
                io(NativeOperation.CONVERSATION_WRITE) {
                    it.takeoverConversation(request.runtimeId, request.conversationId, request.owner.takeover.ownerToken, method)
                }
            }
        } finally {
            mutableState.update { it.copy(takeoverPending = null) }
        }
    }
}

@Composable
internal fun TakeoverConfirmation(request: TakeoverRequest, dismiss: () -> Unit, confirm: () -> Unit) {
    val content = request.owner.takeover.confirmation ?: return
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(L10n.text(content.title)) },
        text = { Text(content.paragraphs.joinToString("\n\n") { L10n.text(it) }) },
        dismissButton = { TextButton(onClick = dismiss) { Text(L10n.text("取消")) } },
        confirmButton = { TextButton(onClick = confirm) { Text(L10n.text(content.action), color = MaterialTheme.colorScheme.error) } },
    )
}

@Composable
internal fun ExternalControllerStatus(state: ConversationState, turns: TurnActions, runningElsewhere: Boolean) {
    val request = state.displayOwnerRequest ?: return
    val owner = request.owner
    val name = L10n.text(owner.name)
    val status = L10n.text("由 {value} 控制", name)
    var details by remember(request) { mutableStateOf(false) }
    var confirmation by remember(request) { mutableStateOf(false) }
    Row(Modifier.padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        TextButton(
            onClick = { details = true }, modifier = Modifier.weight(1f),
            contentPadding = PaddingValues(0.dp),
        ) {
            Text(
                if (runningElsewhere) listOf(status, L10n.text("正在其他地方运行")).joinToString(L10n.text("，")) else status,
                Modifier.fillMaxWidth(),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (state.takeoverRequest != null || state.takeoverPending != null) {
            TextButton(enabled = !state.busy && state.takeoverPending == null, onClick = {
                if (owner.takeover.confirmation != null) confirmation = true else turns.takeover(request)
            }) {
                Text(if (state.takeoverPending != null) L10n.text("正在接管…") else L10n.text("接管"))
            }
        }
    }
    state.currentTakeoverFailure?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 8.dp)) }
    if (details) AlertDialog(
        onDismissRequest = { details = false },
        title = { Text(L10n.text("由 {value} 控制", name)) },
        text = { Text(buildList {
            add(if (state.controls.inputAccess == InputAccess.EXTERNAL_QUEUE) L10n.text("发送后由 {value} 执行。", name)
                else L10n.text("当前由 {value} 控制，暂不能发送。", name))
            if (owner.usesOwnerSettings) add(L10n.text("沿用持有方的模型、推理强度和权限。"))
            owner.takeover.unavailableReason?.let { add(L10n.diagnostic(it)) }
            state.currentTakeoverFailure?.let { add(it) }
        }.joinToString("\n\n")) },
        confirmButton = { TextButton(onClick = { details = false }) { Text(L10n.text("关闭")) } },
    )
    if (confirmation) TakeoverConfirmation(request, { confirmation = false }) {
        confirmation = false
        if (state.takeoverRequest == request) turns.takeover(request)
    }
}
