package app.velune.android

import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.TurnSettings
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ConversationExecutionSettings(
    firstStep: ExecutionSettingsStep,
    context: NewSessionContext?,
    header: ConversationHeader,
    settings: ExecutionSettingsState,
    listing: DeviceListing,
    actions: ExecutionSettingsChoices,
    dismiss: () -> Unit,
    choose: (NewConversationDestination) -> Unit,
    quota: ConversationQuotaSource?,
    quotaResult: MutableState<ConversationQuotaResult>,
) {
    ModalBottomSheet(sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), onDismissRequest = dismiss) {
        val quotaView = quota?.let { observeConversationQuota(it, quotaResult, header.connectionInterrupted) }
        ConversationExecutionSettingsContent(
            firstStep, context, header, settings, listing,
            actions,
            dismiss, choose, quotaView = quotaView,
        )
    }
}

internal data class ExecutionSettingsChoices(
    val selectRuntime: (String) -> Unit,
    val select: (ModelSelection?) -> Unit,
    val selectEffort: (String?) -> Unit,
    val selectPermissionMode: (String?) -> Unit,
    val loadComposerCatalog: () -> Unit,
    val retry: () -> Unit = loadComposerCatalog,
) {
    companion object {
        fun forMessage(
            choice: TurnChoice,
            selectRuntime: (String) -> Unit,
            update: (TurnChoice) -> Unit,
            retry: () -> Unit,
        ) = ExecutionSettingsChoices(
            selectRuntime = selectRuntime,
            select = { update(choice.selectingModel(it)) },
            selectEffort = { update(choice.copy(effort = it)) },
            selectPermissionMode = { update(choice.copy(permissionMode = it)) },
            loadComposerCatalog = {},
            retry = retry,
        )
    }
}

@Composable
internal fun ConversationExecutionSettingsContent(
    firstStep: ExecutionSettingsStep,
    context: NewSessionContext?,
    header: ConversationHeader,
    settings: ExecutionSettingsState,
    listing: DeviceListing,
    actions: ExecutionSettingsChoices,
    dismiss: () -> Unit,
    choose: (NewConversationDestination) -> Unit = {},
    returnToEditor: Boolean = false,
    original: TurnSettings? = null,
    quotaView: ConversationQuotaView? = null,
) {
    val state = settings.turn
    var step by remember(firstStep) { mutableStateOf(firstStep) }
    var peer by remember(context?.peer) { mutableStateOf(context?.peer) }
    val current = context?.destination
    val selectedProject = context?.let { session -> session.projects().find(session::isCurrentProject) }
    val sites = when {
        context == null -> emptyList()
        current?.projectId == null -> context.noProjectSites()
        selectedProject != null -> context.activeSites(selectedProject)
        else -> emptyList()
    }
    val agent = listing.harnessLabels[state.selectedRuntimeId] ?: header.harness
    val recorded = original?.takeIf { it.runtimeId == state.selectedRuntimeId }
    val originalAgent = original?.runtimeId?.let(listing.harnessLabels::get)
    val agentName = agent?.displayName
    val deviceName = header.device ?: L10n.text("设备暂不可用")
    val canEdit = settings.canEdit
    val switchReason = when {
        context != null && sites.isEmpty() -> L10n.text("请在管理项目中检查可用的执行目录")
        context != null -> null
        settings.access == ExecutionSettingsAccess.OWNER_SETTINGS -> L10n.text("沿用持有方的模型、推理强度和权限。")
        settings.access == ExecutionSettingsAccess.READ_ONLY -> L10n.text("子代理会话只读")
        header.connectionInterrupted -> L10n.text("设备连接恢复后可以切换")
        settings.access == ExecutionSettingsAccess.BUSY || state.switchingRuntime -> L10n.text("正在准备下一轮")
        !state.canSwitch -> L10n.text("此会话不支持切换下一轮代理")
        listing.enabledHarnesses.none { it.id != state.selectedRuntimeId } -> L10n.text("此设备没有其他可用代理")
        else -> null
    }
    val goBack: () -> Unit = {
        step = if (step == ExecutionSettingsStep.DEVICE_AGENT) ExecutionSettingsStep.DEVICE else ExecutionSettingsStep.OVERVIEW
    }
    val back: () -> Unit = { if (step == firstStep) dismiss() else goBack() }
    SheetBackHandler(enabled = step != firstStep || returnToEditor, onBack = back)
    ExecutionSettingsHeader(
        title = when (step) {
            ExecutionSettingsStep.DEVICE -> L10n.text("选择执行设备")
            ExecutionSettingsStep.AGENT, ExecutionSettingsStep.DEVICE_AGENT -> L10n.text("选择代理")
            ExecutionSettingsStep.MODEL -> L10n.text("模型与推理")
            ExecutionSettingsStep.PERMISSION -> L10n.text("权限模式")
            ExecutionSettingsStep.OVERVIEW -> if (context == null && !returnToEditor) L10n.text("下一轮执行设置") else L10n.text("执行设置")
        },
        subtitle = when (step) {
            ExecutionSettingsStep.MODEL -> agent?.name
            ExecutionSettingsStep.DEVICE_AGENT -> sites.firstOrNull { it.device.peerId == peer }?.device?.name
            else -> null
        },
        onBack = back.takeIf { step != firstStep || returnToEditor },
        done = dismiss,
    )
    if (step == ExecutionSettingsStep.OVERVIEW) {
        Box(Modifier.fillMaxWidth().padding(start = 20.dp, end = 20.dp, bottom = 8.dp)) {
            LocationMetadata(
                project = null,
                device = deviceName.takeIf { context == null },
                environment = agent?.customEnvironmentName ?: agent?.environmentLabel ?: L10n.text("未确认"),
                style = MaterialTheme.typography.bodySmall,
            )
        }
    }
    key(step) {
        when (step) {
            ExecutionSettingsStep.MODEL -> {
                LaunchedEffect(state.selectedRuntimeId, state.nextTurn != null) { actions.loadComposerCatalog() }
                ComposerModelChoices(
                    state, canEdit && state.nextTurn != null, actions.select, actions.selectEffort, actions.retry,
                    status = if (state.switchingRuntime) L10n.text("正在切换代理…") else settings.failure,
                    statusIsError = !state.switchingRuntime,
                    original = recorded,
                )
            }
            ExecutionSettingsStep.PERMISSION -> ComposerPermissionChoices(
                state.nextTurn, state.explicitTurnChoice?.permissionMode, canEdit && state.nextTurn != null,
                choose = { mode -> actions.selectPermissionMode(mode); goBack() },
                original = recorded,
            )
            else -> LazyColumn(Modifier.navigationBarsPadding().padding(bottom = 12.dp)) {
                when (step) {
                    ExecutionSettingsStep.OVERVIEW -> {
                        if (context != null) item {
                            SetupChoice(
                                L10n.text("执行设备"), deviceName, enabled = canEdit && sites.isNotEmpty(),
                            ) { step = ExecutionSettingsStep.DEVICE }
                        }
                        item {
                            SetupChoice(
                                L10n.text("代理"), listOfNotNull(agentName, switchReason).joinToString("\n"),
                                enabled = canEdit && switchReason == null,
                                annotation = originalAgent?.name?.takeIf { originalAgent.id != state.selectedRuntimeId }
                                    ?.let { L10n.text("原轮次：{value}", it) },
                            ) { step = ExecutionSettingsStep.AGENT }
                        }
                        item {
                            val model = state.nextTurn.executionSummary(recorded).text
                            val originalModel = original?.let {
                                ExecutionSummary(it.model?.let(::compactModelName) ?: L10n.text("自动"), it.effort).text
                            }
                            SetupChoice(
                                L10n.text("模型与推理"), model, enabled = canEdit,
                                annotation = originalModel?.takeIf { it != model }?.let { L10n.text("原轮次：{value}", it) },
                            ) {
                                step = ExecutionSettingsStep.MODEL
                            }
                        }
                        if (quotaView != null) accountQuotaItems(quotaView, header.connection, listing.usageDisplay)
                        if (!state.nextTurn?.permissionModes.isNullOrEmpty() || state.nextTurn?.chosenPermissionUnavailable == true) item {
                            val permission = state.composerPermissionLabel ?: L10n.text("代理默认")
                            val originalPermission = original?.permissionMode?.let { id -> originalAgent?.permissionLabels?.get(id)?.let { L10n.text(it) } ?: id }
                            SetupChoice(
                                L10n.text("权限"), permission, enabled = canEdit,
                                annotation = originalPermission?.takeIf { state.explicitTurnChoice?.permissionMode != original?.permissionMode }
                                    ?.let { L10n.text("原轮次：{value}", it) },
                            ) { step = ExecutionSettingsStep.PERMISSION }
                        }
                    }
                    ExecutionSettingsStep.DEVICE -> {
                        if (sites.isEmpty()) item {
                            Text(L10n.text("当前项目没有可用的执行设备"), Modifier.padding(24.dp),
                                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        items(sites.distinctBy { it.device.peerId }, key = { it.device.peerId }) { site ->
                            SetupChoice(site.device.name, selected = current?.peer == site.device.peerId, enabled = canEdit, titleLines = Int.MAX_VALUE) {
                                val matching = sites.filter { it.device.peerId == site.device.peerId }
                                val only = matching.singleOrNull()
                                if (only != null) choose(only.destination())
                                else {
                                    peer = site.device.peerId
                                    step = ExecutionSettingsStep.DEVICE_AGENT
                                }
                            }
                        }
                    }
                    ExecutionSettingsStep.AGENT, ExecutionSettingsStep.DEVICE_AGENT -> if (context != null) {
                        val device = if (step == ExecutionSettingsStep.DEVICE_AGENT) peer else context.peer
                        items(sites.filter { it.device.peerId == device }, key = { it.agent.id }) { site ->
                            SetupChoice(site.agent.name, L10n.text("运行环境：{value}", site.agent.environmentLabel ?: L10n.text("未确认")),
                                selected = current != null && current.peer == site.device.peerId && current.runtimeId == site.agent.id, enabled = canEdit) {
                                choose(site.destination())
                            }
                        }
                    } else {
                        val enabledAgents = listing.enabledHarnesses
                        val retained = listing.harnessLabels[state.selectedRuntimeId]
                            ?.takeUnless { it.enabled || enabledAgents.any { agent -> agent.id == it.id } }
                        val agents = listOfNotNull(retained) + enabledAgents
                        items(agents, key = { it.id }) { candidate ->
                            SetupChoice(candidate.displayName, L10n.text("运行环境：{value}", candidate.environmentLabel ?: L10n.text("未确认")),
                                selected = candidate.id == state.selectedRuntimeId, enabled = switchReason == null && candidate.enabled,
                                trailingLabel = L10n.text("原轮次").takeIf { original?.runtimeId == candidate.id }) {
                                actions.selectRuntime(candidate.id)
                                step = ExecutionSettingsStep.OVERVIEW
                            }
                        }
                    }
                    ExecutionSettingsStep.MODEL, ExecutionSettingsStep.PERMISSION -> Unit
                }
            }
        }
    }
}

internal enum class ExecutionSettingsStep { OVERVIEW, DEVICE, AGENT, DEVICE_AGENT, MODEL, PERMISSION }

@Composable
internal fun ExecutionSettingsHeader(
    title: String,
    subtitle: String?,
    onBack: (() -> Unit)?,
    done: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        if (onBack != null) IconButton(onClick = onBack) {
            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回"))
        }
        Column(Modifier.weight(1f).padding(8.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            if (subtitle != null) Text(
                subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        TextButton(onClick = done) { Text(L10n.text("完成")) }
    }
}

@Composable
internal fun SetupChoice(
    title: String,
    detail: String? = null,
    selected: Boolean? = null,
    enabled: Boolean = true,
    annotation: String? = null,
    trailingLabel: String? = null,
    titleLines: Int = 2,
    open: () -> Unit,
) {
    val action = if (selected != null) {
        Modifier.selectable(selected, enabled = enabled, role = Role.RadioButton, onClick = open)
    } else {
        Modifier.clickable(enabled = enabled, role = Role.Button, onClick = open)
    }
    ListItem(
        headlineContent = { Text(title, maxLines = titleLines, overflow = TextOverflow.Ellipsis) },
        supportingContent = if (detail.isNullOrEmpty() && annotation == null) null else ({
            Column {
                detail?.takeIf(String::isNotEmpty)?.let { Text(it, maxLines = 4, overflow = TextOverflow.Ellipsis) }
                annotation?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
            }
        }),
        trailingContent = {
            if (selected != null) Row(verticalAlignment = Alignment.CenterVertically) {
                trailingLabel?.let { Text(it, style = MaterialTheme.typography.labelSmall) }
                RadioButton(selected, onClick = null, enabled = enabled)
            }
            else Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null)
        },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = Modifier.heightIn(min = 48.dp).alpha(if (enabled) 1f else 0.55f).then(action),
    )
}
