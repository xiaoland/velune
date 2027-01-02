package app.velune.android

import app.velune.bindings.conversation.ControlHandoff
import app.velune.bindings.conversation.InputAccess
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.RunState
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.composerSlashAllows

@Composable
internal fun ConversationComposer(
    state: ConversationState,
    actions: ComposerActions,
    listing: DeviceListing,
    connectionInterrupted: Boolean,
    canDefer: Boolean,
    dispatchPending: Boolean,
    newConversation: Boolean,
    destinationPending: Boolean,
    projectUnavailable: Boolean,
    openExecutionSettings: (ExecutionSettingsStep) -> Unit,
    showQueue: () -> Unit,
    queueSheetVisible: Boolean,
    automaticRecovery: Boolean,
    destinationControls: (@Composable () -> Unit)? = null,
) {
    val text = state.composer.draft
    val unavailable = if (canDefer || dispatchPending) L10n.text("加入待执行操作") else null
    val spacing = LocalAppearance.current.spacingScale
    val dock = rememberComposerDock()
    val selectedAgent = listing.harnessLabels[state.execution.selectedRuntimeId]
    val agentUnavailable = selectedAgent?.availabilityMessage.takeUnless { state.controls.inputAccess == InputAccess.EXTERNAL_QUEUE }
    val chooseAttachments = rememberComposerAttachmentPicker(actions.addAttachments)
    val canAttach = state.canEditDraft && !state.loading && !state.composer.waitingForHistory &&
        !state.busy && !connectionInterrupted && !destinationPending && !state.composer.uploadingAttachment
    val stop = state.stopAction(automaticRecovery, connected = !connectionInterrupted || canDefer)
    val latestStop by rememberUpdatedState(stop)
    val dispatchStop by rememberUpdatedState(actions.turns.stop)
    var confirmingStop by remember { mutableStateOf<ResolvedComposerStop?>(null) }
    val requestStop: (ResolvedComposerStop) -> Unit = { selection ->
        if (selection == latestStop) selection.request({ confirmingStop = it }, dispatchStop)
    }
    val slashCommands = buildList {
        if (!destinationPending && state.executionSettings().canEdit) {
            val nextTurn = state.execution.nextTurn
            add(ComposerSlashAction("model", L10n.text("选择模型")) { openExecutionSettings(ExecutionSettingsStep.MODEL) })
            if (nextTurn != null && !nextTurn.chosenModelUnavailable && nextTurn.efforts.isNotEmpty()) {
                add(ComposerSlashAction("effort", L10n.text("推理强度")) { openExecutionSettings(ExecutionSettingsStep.MODEL) })
            }
            if (nextTurn != null && (nextTurn.permissionModes.isNotEmpty() || nextTurn.chosenPermissionUnavailable)) {
                add(ComposerSlashAction("permission", L10n.text("权限模式")) { openExecutionSettings(ExecutionSettingsStep.PERMISSION) })
            }
            if (newConversation) {
                add(ComposerSlashAction("runtime", L10n.text("选择代理")) { openExecutionSettings(ExecutionSettingsStep.AGENT) })
                add(ComposerSlashAction("cwd", L10n.text("执行位置")) { openExecutionSettings(ExecutionSettingsStep.DEVICE) })
            }
        }
        if (canAttach) add(ComposerSlashAction("attach", L10n.text("添加附件"), perform = chooseAttachments))
        if (!connectionInterrupted && state.controls.canCompact) {
            add(ComposerSlashAction("compact", L10n.text("压缩上下文"), perform = actions.turns.compact))
        }
        if (stop?.enabled == true) add(ComposerSlashAction("stop", stop.title) { requestStop(stop) })
        if (!connectionInterrupted && !destinationPending && !projectUnavailable && agentUnavailable == null && state.canSubmitNextTurn &&
            state.controls.canResume &&
            state.submitAction(automaticRecovery, hasDraft = false) == SubmitAction.RESUME) {
            add(ComposerSlashAction("continue", L10n.text("继续上一轮"),
                perform = actions.turns.resumeTurn))
        }
    }
    Column(
        Modifier.fillMaxWidth().then(dock.outerPadding()),
        verticalArrangement = Arrangement.spacedBy(6.dp * spacing),
    ) {
        ComposerStatus(state, actions, connectionInterrupted, automaticRecovery, agentUnavailable)
        state.pendingInput?.let { PendingInputPreview(it) }
        if (state.queue.messages.isNotEmpty()) QueuePreview(state, actions.delivery, connectionInterrupted, showQueue)
        if (!queueSheetVisible) state.queue.notice?.let { QueueStatusText(it) }
        if (destinationControls != null) Box(with(dock) { Modifier.controlPadding() }) { destinationControls() }
        ComposerEditor(
            text = text,
            placeholder = unavailable ?: L10n.text("给代理发消息"),
            onText = actions.editDraft,
            files = state.composer.attachments.map { ComposerFileChip(it.id, it.name, status = it.deliveryIssue?.let(L10n::diagnostic), unavailable = it.deliveryIssue != null) },
            removeFile = actions.removeAttachment,
            readOnly = !state.canEditDraft,
            large = newConversation,
            cursorRequest = state.queue.withdrawal?.sequence,
            slashCommands = slashCommands,
            focusRequest = actions.focusRequested,
            focusHandled = actions.focusHandled,
            hasAttachments = state.composer.attachments.isNotEmpty() || state.composer.uploadingAttachment,
            modifier = Modifier.then(dock.background(
                MaterialTheme.colorScheme.surfaceContainerHigh, MaterialTheme.colorScheme.outlineVariant,
            )),
            afterInput = {
                if (state.composer.followsCodex) {
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(L10n.text("来自 Codex 的草稿"), Modifier.weight(1f), style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                        TextButton(onClick = { actions.editDraft("") }, enabled = state.canEditDraft && !state.busy && !state.composer.uploadingAttachment) {
                            Text(L10n.text("清除草稿"))
                        }
                    }
                }
            },
        ) { draftMatchesEditor ->
            ComposerAttachmentIcon(canAttach, state.composer.uploadingAttachment, chooseAttachments)
            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                val ownerSettings = state.executionSettings().access == ExecutionSettingsAccess.OWNER_SETTINGS
                ExecutionTargetButton(state.execution.nextTurn.executionSummary(), selectedAgent,
                    enabled = !destinationPending || ownerSettings, readOnly = ownerSettings,
                    onClick = { openExecutionSettings(ExecutionSettingsStep.OVERVIEW) })
            }
            ComposerActionButtons(
                state, actions.turns, automaticRecovery, connected = !connectionInterrupted && !dispatchPending,
                canDefer = canDefer || (!connectionInterrupted && dispatchPending),
                inputEnabled = draftMatchesEditor && !destinationPending && (!projectUnavailable || state.controls.inputAccess == InputAccess.EXTERNAL_QUEUE),
                unavailable = unavailable, stop = stop, requestStop = requestStop, executionBlocked = agentUnavailable != null,
            )
        }
    }
    LaunchedEffect(stop, confirmingStop) {
        if (confirmingStop != stop) confirmingStop = null
    }
    confirmingStop?.takeIf { it == stop }?.let { pending ->
        ComposerStopConfirmation(pending, close = { confirmingStop = null }) {
            confirmingStop = null
            pending.confirm(latestStop, dispatchStop)
        }
    }

}

@Composable
internal fun ComposerEditor(
    text: String,
    onText: (String) -> Unit,
    files: List<ComposerFileChip>,
    removeFile: (String) -> Unit,
    readOnly: Boolean,
    modifier: Modifier = Modifier,
    large: Boolean = false,
    placeholder: String = L10n.text("给代理发消息"),
    cursorRequest: Long? = null,
    slashCommands: List<ComposerSlashAction> = emptyList(),
    hasAttachments: Boolean = files.isNotEmpty(),
    focusRequest: Boolean = false,
    focusHandled: () -> Unit = {},
    afterInput: @Composable () -> Unit = {},
    controls: @Composable RowScope.(draftMatchesEditor: Boolean) -> Unit,
) {
    val spacing = LocalAppearance.current.spacingScale
    val field = rememberMessageInput(text, onText, cursorRequest)
    var focused by remember { mutableStateOf(false) }
    val editorFocus = remember { FocusRequester() }
    LaunchedEffect(focusRequest) {
        if (focusRequest) {
            editorFocus.requestFocus()
            focusHandled()
        }
    }
    val visible = field.text.toString()
    val slash = if (focused && !readOnly && slashCommands.isNotEmpty() && field.composition == null &&
        field.selection.collapsed) composerSlashToken(visible, field.selection.start) else null
    val latestCommands by rememberUpdatedState(slashCommands)
    val latestHasAttachments by rememberUpdatedState(hasAttachments)
    val latestVisible by rememberUpdatedState(visible)
    val latestEditable by rememberUpdatedState(!readOnly)
    Column(Modifier.fillMaxWidth().then(modifier)) {
        if (files.isNotEmpty()) ComposerAttachmentChips(files, !readOnly, removeFile)
        MessageInput(
            field, placeholder, readOnly,
            modifier = Modifier.focusRequester(editorFocus).onFocusChanged { focused = it.isFocused }
                .animateContentSize(tween(durationMillis = 120)),
            fieldPadding = PaddingValues(horizontal = 16.dp, vertical = (if (large) 16.dp else 8.dp) * spacing),
            minHeight = if (large) 64.dp else 48.dp,
            alignment = if (large) Alignment.TopStart else Alignment.CenterStart,
            maxLines = 6,
        )
        if (slash != null) {
            val revised = visible.removeRange(slash.start, slash.end)
            fun allows(name: String, remaining: String, attachments: Boolean) =
                composerSlashAllows(name, remaining, attachments, slash.start == 0, false)
            val candidates = slashCommands.filter { allows(it.name, revised, hasAttachments) }
            ComposerSlashChoices(slash, candidates) { action ->
                val current = latestVisible
                if (!focused || !latestEditable || field.composition != null || !field.selection.collapsed ||
                    field.text.toString() != current || current != visible || composerSlashToken(current, field.selection.start) != slash
                ) return@ComposerSlashChoices
                val resolved = latestCommands.firstOrNull {
                    it.name == action.name && allows(it.name, revised, latestHasAttachments)
                } ?: return@ComposerSlashChoices
                field.edit {
                    replace(slash.start, slash.end, "")
                    selection = TextRange(slash.start)
                }
                onText(revised)
                resolved.perform()
            }
        }
        afterInput()
        Row(
            Modifier.fillMaxWidth().padding(start = 10.dp, end = 8.dp, bottom = 8.dp * spacing),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            // 文本控件与共享草稿可能在相邻帧更新。只有编辑器中的原文能提交。
            controls(visible == text)
        }
    }
}

@Composable
private fun ComposerStatus(
    state: ConversationState, actions: ComposerActions, connectionInterrupted: Boolean, automaticRecovery: Boolean,
    agentUnavailable: String?,
) {
    val lockMessage = if (connectionInterrupted) null else when (state.controls.inputAccess) {
        InputAccess.EDITABLE, InputAccess.EXTERNAL_QUEUE -> null
        InputAccess.CHECKING_CONTROL -> L10n.text("正在检查会话控制权…")
        InputAccess.EXTERNAL_CONTROLLER -> L10n.text("另一个客户端正在控制此会话，草稿可继续编辑，暂不能发送。")
        InputAccess.CONTROL_UNAVAILABLE -> L10n.text("暂时无法确认会话控制权，正在重试。")
        InputAccess.EXTERNAL_EXECUTION -> L10n.text("其他客户端正在执行。可继续编辑草稿，等本轮结束后再发送。")
        InputAccess.READ_ONLY -> if (state.canEditDraft) L10n.text("此会话当前不能提交，草稿可继续编辑。") else L10n.text("此会话当前只可阅读。")
    }
    val runningElsewhere = state.runState == RunState.ELSEWHERE && lockMessage == null
    if (!connectionInterrupted && state.displayOwnerRequest != null) {
        ExternalControllerStatus(state, actions.turns, runningElsewhere)
    } else when (state.controls.controlHandoff.takeUnless { connectionInterrupted }) {
        ControlHandoff.RELEASED, ControlHandoff.RELEASING -> Row(Modifier.padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            val releasing = state.controls.controlHandoff == ControlHandoff.RELEASING
            Text(if (releasing) L10n.text("正在交还控制权…") else L10n.text("控制权已交还"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
            TextButton(onClick = { actions.turns.setConversationHandoff(false) }, enabled = !state.busy && !connectionInterrupted) {
                Text(if (releasing) L10n.text("取消交接") else L10n.text("恢复 Velune 执行"))
            }
        }
        ControlHandoff.CAN_RELEASE, null -> lockMessage?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 8.dp))
        }
    }
    val preparing = when {
        connectionInterrupted || state.displayOwnerRequest != null || lockMessage != null || state.composer.failure != null || automaticRecovery -> null
        agentUnavailable != null -> agentUnavailable
        state.readyForNewTurn -> L10n.text("会话当前无法继续，请刷新会话再试。").takeIf {
            state.conversation != null && !state.controls.canSend && !state.controls.canQueue && !state.controls.canCancel && !state.running &&
                !state.busy && !state.controls.isCompacting && state.interactions.isEmpty() &&
                state.controls.controlHandoff != ControlHandoff.RELEASED && state.controls.controlHandoff != ControlHandoff.RELEASING
        }
        state.execution.switchingRuntime -> L10n.text("正在切换代理…")
        state.execution.nextTurn?.canStart == true -> null
        state.execution.modelCatalogFailure != null -> state.execution.modelCatalogFailure
        else -> null
    }
    preparing?.let { notice ->
        Text(
            notice,
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 8.dp),
        )
    }
    val progress = state.queueProgress
    val runNotice = when {
        state.submittingFollowUp == FollowUpSubmission.REPLY -> Tone.Active to state.submittingFollowUp.progress
        automaticRecovery -> null
        state.runState == RunState.STOPPING -> Tone.Attention to L10n.text("正在停止")
        progress != null -> Tone.Active to progress
        runningElsewhere && state.displayOwnerRequest == null -> Tone.Attention to L10n.text("正在其他地方运行")
        else -> null
    }
    runNotice?.let { (tone, label) ->
        Row(Modifier.padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            StatusDot(tone, size = 7.dp)
            Text(label, style = MaterialTheme.typography.labelMedium, color = tone.color(), modifier = Modifier.padding(start = 6.dp))
        }
    }
}
