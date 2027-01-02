package app.velune.android

import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.PlaylistAdd
import androidx.compose.material.icons.automirrored.filled.KeyboardReturn
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.StopCircle
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.PlainTooltip
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TooltipAnchorPosition
import androidx.compose.material3.TooltipBox
import androidx.compose.material3.TooltipDefaults
import androidx.compose.material3.rememberTooltipState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ComposerStopAction
import app.velune.bindings.application.ComposerStopKind

@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun ComposerActionButtons(
    state: ConversationState,
    actions: TurnActions,
    recovering: Boolean,
    connected: Boolean,
    canDefer: Boolean,
    inputEnabled: Boolean,
    unavailable: String?,
    executionBlocked: Boolean = false,
    stop: ResolvedComposerStop?,
    requestStop: (ResolvedComposerStop) -> Unit,
) {
    val submit = state.submitAction(recovering)
    val progress = state.submissionProgress
    val ready = (connected || canDefer && submit != SubmitAction.RESUME) && inputEnabled && state.canSubmitNextTurn && !executionBlocked
    val sendReady = ready && state.controls.canSend && !recovering
    ReportLoadFrame("conversation_send_ready", sendReady)
    if (stop != null && state.pendingStop == stop.target) {
        ComposerProgress(L10n.text("等待运行时回执"))
    } else if (stop != null) {
        key(stop.action, stop.target) {
            ComposerIconButton(stop.title, stop.enabled, { requestStop(stop) }, primary = submit == null, destructive = stop.force) {
                Icon(if (stop.force) Icons.Filled.StopCircle else Icons.Filled.Stop, contentDescription = stop.title)
            }
        }
    }
    if (progress != null) {
        ComposerProgress(progress)
    } else if (submit != null) {
        // Cancel a press if the action changes before the finger lifts.
        key(submit) {
            when (submit) {
                SubmitAction.RESUME -> ComposerIconButton(unavailable ?: L10n.text("继续上一轮"), ready, actions.resumeTurn) {
                    Icon(Icons.Filled.PlayArrow, contentDescription = L10n.text("继续"))
                }
                SubmitAction.QUEUE -> {
                    val queue = { actions.queue(state.composer.draft.trim()) }
                    val steer = { actions.steer(state.composer.draft.trim()) }
                    if (state.offersInsertion(submit, connected && ready)) {
                        ComposerQueueMenu(queue, steer)
                    } else {
                        ComposerIconButton(unavailable ?: state.controls.externalController?.let { L10n.text("等待 {value} 执行", L10n.text(it.name)) } ?: L10n.text("排队，本轮结束后发送"), ready, queue) {
                            Icon(Icons.AutoMirrored.Filled.PlaylistAdd, contentDescription = L10n.text("排队"))
                        }
                    }
                }
                SubmitAction.SEND -> ComposerIconButton(
                    unavailable ?: L10n.text("发送消息"), sendReady && state.composer.hasInput, { actions.send(state.composer.draft.trim()) },
                    modifier = Modifier.semantics { testTagsAsResourceId = true }
                        .testTag(if (sendReady) "composer_send_ready" else "composer_send_waiting"),
                ) { Icon(Icons.Filled.ArrowUpward, contentDescription = L10n.text("发送")) }
            }
        }
    }
}

@Composable
private fun ComposerQueueMenu(queue: () -> Unit, steer: () -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        Box(
            Modifier.size(48.dp).combinedClickable(
                role = Role.Button,
                onClick = queue,
                onLongClickLabel = L10n.text("选择发送方式"),
                onLongClick = { expanded = true },
            ).semantics { contentDescription = L10n.text("排队，本轮结束后发送") },
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier.size(40.dp).background(MaterialTheme.colorScheme.primary, CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Icon(Icons.AutoMirrored.Filled.PlaylistAdd, null, tint = MaterialTheme.colorScheme.onPrimary)
            }
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            DropdownMenuItem(
                text = { Text(L10n.text("排队，本轮结束后发送")) },
                leadingIcon = { Icon(Icons.AutoMirrored.Filled.PlaylistAdd, null) },
                onClick = { expanded = false; queue() },
            )
            DropdownMenuItem(
                text = { Text(L10n.text("插入本轮")) },
                leadingIcon = { Icon(Icons.AutoMirrored.Filled.KeyboardReturn, null) },
                modifier = Modifier.semantics {
                    contentDescription = L10n.text("插入正在运行的本轮，沿用本轮的模型和推理强度")
                },
                onClick = { expanded = false; steer() },
            )
        }
    }
}

@Composable
private fun ComposerProgress(label: String) {
    Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
        CircularProgressIndicator(
            Modifier.size(22.dp).semantics { contentDescription = label },
            strokeWidth = 2.dp,
        )
    }
}

internal data class ResolvedComposerStop(val action: ComposerStopAction, val target: String, val enabled: Boolean) {
    val force: Boolean get() = action.kind == ComposerStopKind.FORCE_END
    val title: String get() = when (action.kind) {
        ComposerStopKind.STOP -> L10n.text("停止")
        ComposerStopKind.CANCEL_PREPARATION -> L10n.text("取消压缩")
        ComposerStopKind.CANCEL_DISPATCH -> L10n.text("取消发送")
        ComposerStopKind.STOP_RECOVERY -> L10n.text("停止自动恢复")
        ComposerStopKind.FORCE_END -> L10n.text("强制结束")
    }

    fun request(confirm: (ResolvedComposerStop) -> Unit, dispatch: (String) -> Unit) {
        if (!enabled) return
        if (action.requiresConfirmation) confirm(this) else dispatch(target)
    }

    fun confirm(current: ResolvedComposerStop?, dispatch: (String) -> Unit) {
        if (enabled && this == current && action.requiresConfirmation) dispatch(target)
    }
}

@Composable
internal fun ComposerStopConfirmation(stop: ResolvedComposerStop, close: () -> Unit, confirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = close,
        title = { Text(if (stop.force) L10n.text("强制结束？") else L10n.text("停止自动恢复？")) },
        text = { Text(if (stop.force) L10n.text("将断开运行连接。本轮结果可能未知，发送队列会暂停。") else L10n.text("当前回复也会停止。")) },
        confirmButton = {
            TextButton(onClick = confirm) { Text(stop.title, color = MaterialTheme.colorScheme.error) }
        },
        dismissButton = { TextButton(onClick = close) { Text(L10n.text("取消")) } },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ComposerIconButton(
    help: String,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    primary: Boolean = true,
    destructive: Boolean = false,
    icon: @Composable () -> Unit,
) {
    TooltipBox(
        positionProvider = TooltipDefaults.rememberTooltipPositionProvider(TooltipAnchorPosition.Above),
        tooltip = { PlainTooltip { Text(help) } },
        state = rememberTooltipState(),
    ) {
        // Keep the whole 48 dp target clickable inside the tooltip, including the rim outside the 40 dp disc.
        val colors = MaterialTheme.colorScheme
        IconButton(
            onClick = onClick, enabled = enabled,
            modifier = modifier.size(48.dp).semantics { if (!enabled) stateDescription = help },
            colors = if (primary) IconButtonDefaults.iconButtonColors(
                contentColor = if (destructive) colors.onError else colors.onPrimary,
                disabledContentColor = colors.onSurfaceVariant,
            ) else IconButtonDefaults.iconButtonColors(),
        ) {
            if (primary) {
                val fill = when {
                    !enabled -> colors.surfaceContainerHighest
                    destructive -> colors.error
                    else -> colors.primary
                }
                Box(Modifier.size(40.dp).background(fill, CircleShape), contentAlignment = Alignment.Center) { icon() }
            } else icon()
        }
    }
}
