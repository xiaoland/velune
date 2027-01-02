package app.velune.android

import app.velune.bindings.application.ManagedModelUnavailableReason
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.EffortStatus
import app.velune.bindings.application.effortStatus
import app.velune.bindings.application.ProviderSummary
import app.velune.bindings.application.RuntimeModel
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.TextButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalFocusManager
import kotlinx.coroutines.launch
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.TurnSettings

internal fun NextTurn.effortObservationCaption(): String? {
    previousEffortUnavailable?.let {
        return L10n.text("新模型不支持上次的推理强度 {value}，已改用模型默认值", it)
    }
    if (chosenEffortUnavailable) {
        choice.effort?.let {
            return L10n.text("此模型不支持所选推理强度 {value}，请重新选择或沿用默认值", it)
        }
    }
    return when (effortStatus(effortObservation)) {
        EffortStatus.UNREAD -> L10n.text("尚未确认可选推理强度")
        EffortStatus.RETAINED -> L10n.text("显示上次读取的推理强度")
        EffortStatus.FAILED -> L10n.text("无法读取推理强度：{value}", L10n.diagnostic(effortObservation?.failure?.cause?.message.orEmpty()))
        EffortStatus.EMPTY -> L10n.text("此模型暂无可选推理档位")
        EffortStatus.READY -> null
    }
}

internal data class ExecutionSummary(val model: String, val effort: String?) {
    val text: String get() = listOfNotNull(model, effort).joinToString(L10n.text("，"))
}

internal fun compactModelName(name: String): String = name.removePrefix("Claude ")

internal fun NextTurn.unavailableModelLabel(): String {
    val base = modelName ?: (choice.model as? ModelSelection.Native)?.modelId ?: L10n.text("所选模型")
    return when (modelUnavailableReason) {
        ManagedModelUnavailableReason.PROVIDER_DISABLED,
        ManagedModelUnavailableReason.ROUTE_DISABLED -> L10n.text("{value}（已停用）", base)
        ManagedModelUnavailableReason.NO_AVAILABLE_MEMBERS -> L10n.text("{value}（无可用成员）", base)
        ManagedModelUnavailableReason.MISSING, null -> L10n.text("所选模型不可用")
    }
}

internal fun NextTurn.unavailableModelMessage(): String = when (modelUnavailableReason) {
    ManagedModelUnavailableReason.PROVIDER_DISABLED,
    ManagedModelUnavailableReason.ROUTE_DISABLED ->
        L10n.text("所选模型已停用。请启用对应提供商或模型路由，或重新选择模型。")
    ManagedModelUnavailableReason.NO_AVAILABLE_MEMBERS ->
        L10n.text("所选模型路由没有可用成员。请调整路由成员，或重新选择模型。")
    ManagedModelUnavailableReason.MISSING, null -> L10n.text("所选模型在此设备不可用，请重新选择")
}

internal fun NextTurn?.executionSummary(recorded: TurnSettings? = null): ExecutionSummary {
    if (this?.chosenModelUnavailable == true) {
        val missingSelection = when (modelUnavailableReason) {
            ManagedModelUnavailableReason.MISSING, null -> when (val selection = choice.model) {
                is ModelSelection.Native -> selection.modelId
                is ModelSelection.Managed -> selection.modelRecordKey
                null -> null
            }
            else -> null
        }
        return ExecutionSummary(missingSelection?.let(::compactModelName) ?: unavailableModelLabel(), null)
    }
    val defaultModel = this?.takeIf { it.model == null }?.models?.firstOrNull { it.isDefault }?.name
    val model = (this?.modelName ?: recorded?.model ?: defaultModel)?.takeUnless {
        it.isBlank() || it.equals("Default", ignoreCase = true) || it.startsWith("Default (", ignoreCase = true) || it == "默认模型"
    }
    return ExecutionSummary(model?.let(::compactModelName) ?: L10n.text("自动"), this?.effectiveEffort ?: recorded?.effort)
}

internal val TurnExecutionState.composerPermissionLabel: String?
    get() = if (nextTurn?.chosenPermissionUnavailable == true) L10n.text("所选权限模式不可用，请重新选择")
    else (nextTurn?.permissionModes?.firstOrNull { it.id == explicitTurnChoice?.permissionMode }
        ?: nextTurn?.permissionMode)?.label?.let { L10n.text(it) }

@Composable
internal fun ExecutionTargetButton(
    summary: ExecutionSummary, agent: HarnessLabel?, enabled: Boolean, readOnly: Boolean, onClick: () -> Unit,
) {
    val colors = ButtonDefaults.filledTonalButtonColors()
    FilledTonalButton(
        onClick = onClick,
        enabled = enabled,
        colors = if (readOnly) colors.copy(
            containerColor = colors.disabledContainerColor,
            contentColor = colors.disabledContentColor,
        ) else colors,
        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
        modifier = Modifier.semantics { onClick(label = L10n.text("下一轮执行设置"), action = null) },
    ) {
        BoxWithConstraints {
            val modelStyle = LocalTextStyle.current
            val effortStyle = MaterialTheme.typography.labelSmall
            val measurer = rememberTextMeasurer()
            val density = LocalDensity.current
            val gap = 6.dp
            val badgeWidth = 18.dp
            val arrowWidth = if (readOnly) 0.dp else 16.dp
            val modelWidth = with(density) {
                measurer.measure(summary.model, modelStyle, maxLines = 1, softWrap = false).size.width.toDp()
            }
            val available = maxWidth - arrowWidth - (if (readOnly) 0.dp else gap) - modelWidth
            val effortWidth = summary.effort?.let {
                with(density) { measurer.measure(it, effortStyle, maxLines = 1, softWrap = false).size.width.toDp() } + gap
            }?.takeIf { it <= available }
            val showBadge = agent != null && available - (effortWidth ?: 0.dp) >= badgeWidth + gap
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(gap)) {
                if (showBadge) HarnessBadge(agent, size = badgeWidth)
                Row(Modifier.weight(1f, fill = false), verticalAlignment = Alignment.CenterVertically) {
                    Text(summary.model, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (effortWidth != null) {
                        Text(checkNotNull(summary.effort), Modifier.padding(start = gap), style = effortStyle, maxLines = 1)
                    }
                }
                if (!readOnly) Icon(Icons.Filled.ExpandMore, contentDescription = null, modifier = Modifier.size(arrowWidth))
            }
        }
    }
}

internal data class ModelOption(
    val selection: ModelSelection?,
    val title: String,
    val detail: String,
    val aliases: List<String> = emptyList(),
) {
    fun matches(query: String) = query.isBlank() || query.trim().split(" ").all { term ->
        title.contains(term, ignoreCase = true) || detail.contains(term, ignoreCase = true) ||
            aliases.any { it.contains(term, ignoreCase = true) }
    }
}

internal fun modelOptions(
    models: List<RuntimeModel>,
    providers: List<ProviderSummary>,
    sameAccountModelKeys: List<String> = emptyList(),
): List<ModelOption> {
    val managed = providers.flatMap { provider ->
        provider.models.map { it.recordKey to (provider.name to it) }
    }.toMap()
    return models.map { model ->
        when (val id = model.selection) {
            is ModelSelection.Native -> ModelOption(
                id, model.name, listOfNotNull(id.providerId, id.modelId).joinToString(L10n.text("，")),
            )
            is ModelSelection.Managed -> {
                val source = managed[id.modelRecordKey]
                val title = source?.second?.nickname?.takeIf { it.isNotBlank() } ?: model.name
                val association = L10n.text("与 Codex 同一账号").takeIf { id.modelRecordKey in sameAccountModelKeys }
                val detail = listOfNotNull(source?.first, source?.second?.providerModelId ?: model.providerModelId, association)
                ModelOption(id, title, detail.joinToString(L10n.text("，")), listOf(id.modelRecordKey, model.name))
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ComposerModelChoices(
    state: TurnExecutionState,
    canEdit: Boolean,
    chooseModel: (ModelSelection?) -> Unit,
    chooseEffort: (String?) -> Unit,
    retry: () -> Unit,
    status: String? = null,
    statusIsError: Boolean = false,
    original: TurnSettings? = null,
) {
    val next = state.nextTurn
    val models = if (state.modelObservation?.lastGood != null) next?.models ?: state.catalogModels else state.catalogModels
    val selected = next?.choice?.model ?: state.selection.takeIf { next == null }
    val inherited = next?.hasCurrent == true
    val defaultOption = if (inherited) ModelOption(
        null, if (original == null) L10n.text("沿用当前") else L10n.text("沿用原轮次"),
        models.firstOrNull { it.selection == next.currentModel }?.name ?: L10n.text("使用当前会话的模型设置"),
    ) else ModelOption(
        null, L10n.text("代理默认"), models.firstOrNull { it.isDefault }?.name ?: L10n.text("使用代理的默认模型设置"),
    )
    val sameAccountModelKeys = next?.sameAccountModelKeys.orEmpty()
    val options = remember(models, state.providers, sameAccountModelKeys) {
        modelOptions(models, state.providers, sameAccountModelKeys)
    }
    var query by remember(state.selectedRuntimeId) { mutableStateOf("") }
    val matching = options.filter { it.matches(query) }
    val list = rememberLazyListState()
    val focus = LocalFocusManager.current
    val scope = rememberCoroutineScope()
    LaunchedEffect(query, state.selectedRuntimeId) { list.scrollToItem(0) }
    fun select(option: ModelOption) {
        focus.clearFocus()
        if (query.isBlank()) scope.launch { list.scrollToItem(0) }
        query = ""
        if (option.selection != selected || next?.chosenModelUnavailable == true) chooseModel(option.selection)
    }

    OutlinedTextField(
        value = query, onValueChange = { query = it }, singleLine = true,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 6.dp),
        placeholder = { Text(L10n.text("搜索模型或提供商")) },
        leadingIcon = { Icon(Icons.Filled.Search, contentDescription = null) },
        trailingIcon = if (query.isEmpty()) null else ({
            IconButton(onClick = { query = "" }) { Icon(Icons.Filled.Close, contentDescription = L10n.text("清除搜索")) }
        }),
    )
    LazyColumn(Modifier.navigationBarsPadding().padding(bottom = 16.dp), state = list) {
        if (status != null || next == null || state.modelCatalogFailure != null || state.modelCatalogNote != null) item(key = "status") {
            val message = status ?: state.modelCatalogNote ?: state.modelCatalogFailure ?: L10n.text("正在读取执行配置…")
            Text(
                message, style = MaterialTheme.typography.bodySmall,
                color = if (status != null && statusIsError || state.modelCatalogFailure != null) {
                    MaterialTheme.colorScheme.error
                } else MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp),
            )
            TextButton(
                onClick = retry,
                enabled = !state.loadingModelCatalog && !state.switchingRuntime,
                modifier = Modifier.padding(horizontal = 12.dp),
            ) {
                Text(if (next == null || status != null || state.modelCatalogFailure != null) L10n.text("重试") else L10n.text("重新读取模型"))
            }
        }
        val efforts = next?.takeUnless { it.chosenModelUnavailable }?.efforts.orEmpty()
        if (query.isBlank() && next != null && !next.chosenModelUnavailable) item(key = "effort") {
            ChoiceSectionTitle(L10n.text("推理强度"))
            next.effortObservationCaption()?.let { caption ->
                Text(listOfNotNull(next.effectiveEffort, caption).joinToString(L10n.text("，")),
                    style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 24.dp))
            }
            FlowRow(Modifier.padding(horizontal = 20.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (next.choice.effort != null) {
                    FilterChip(selected = false, enabled = canEdit, onClick = { chooseEffort(null) },
                        label = { Text(L10n.text("沿用会话 / 代理默认")) })
                }
                efforts.forEach { level ->
                    FilterChip(
                        selected = next?.effectiveEffort == level,
                        enabled = canEdit,
                        onClick = { chooseEffort(level) },
                        label = { Text(level) },
                        trailingIcon = if (level == original?.effort) {
                            { Text(L10n.text("原轮次"), style = MaterialTheme.typography.labelSmall) }
                        } else null,
                    )
                }
            }
        }
        if (query.isBlank() && next?.chosenModelUnavailable == true) item(key = "model-unavailable") {
            ChoiceOption(
                next.unavailableModelLabel(), next.unavailableModelMessage(), selected = true, enabled = false,
            ) {}
        }
        if (query.isBlank() && selected != null && next?.chosenModelUnavailable != true &&
            options.none { it.selection == selected }) item(key = "model-retained") {
            val name = when (selected) {
                is ModelSelection.Native -> selected.modelId
                is ModelSelection.Managed -> selected.modelRecordKey
            }
            ChoiceOption(name, L10n.text("已选模型，尚未确认"), selected = true, enabled = false) {}
        }
        if (defaultOption.matches(query)) item(key = "model-default") {
            ChoiceOption(defaultOption.title, defaultOption.detail, selected == null && next != null, canEdit) { select(defaultOption) }
        } else if (matching.isEmpty() && state.modelObservation?.lastGood != null) item {
            Text(L10n.text("没有匹配的模型"), modifier = Modifier.padding(horizontal = 24.dp, vertical = 12.dp))
        }
        for (native in listOf(true, false)) {
            val group = matching.filter { (it.selection is ModelSelection.Native) == native }
            if (group.isEmpty()) continue
            item { ChoiceSectionTitle(if (native) L10n.text("代理原生") else L10n.text("Velune 管理")) }
            items(group, key = { it.selection.toString() }) { option ->
                ChoiceOption(option.title, option.detail.takeIf { it.isNotBlank() }, option.selection == selected, canEdit,
                    original = option.selection == original?.modelSelection) { select(option) }
            }
        }
    }
}

@Composable
internal fun ComposerPermissionChoices(
    next: NextTurn?,
    selected: String?,
    canEdit: Boolean,
    choose: (String?) -> Unit,
    original: TurnSettings? = null,
) {
    val inherited = next?.currentPermissionMode
    LazyColumn(Modifier.navigationBarsPadding().padding(bottom = 16.dp)) {
        item {
            val title = when {
                original != null -> L10n.text("沿用原轮次")
                inherited != null -> L10n.text("沿用当前")
                else -> L10n.text("代理默认")
            }
            val detail = (inherited ?: next?.permissionMode?.takeIf { selected == null })?.label?.let { L10n.text(it) }
            ChoiceOption(title, detail, selected == null, canEdit) { choose(null) }
        }
        items(next?.permissionModes.orEmpty(), key = { it.id }) { mode ->
            ChoiceOption(L10n.text(mode.label), mode.detail.takeIf { it.isNotBlank() }?.let { L10n.text(it) }, selected == mode.id, canEdit,
                original = mode.id == original?.permissionMode) { choose(mode.id) }
        }
    }
}

@Composable
private fun ChoiceSectionTitle(title: String) {
    Text(title, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(start = 24.dp, top = 12.dp, bottom = 4.dp).semantics { heading() })
}

@Composable
private fun ChoiceOption(
    title: String, detail: String?, selected: Boolean, enabled: Boolean, original: Boolean = false, choose: () -> Unit,
) {
    ListItem(
        headlineContent = { Text(title) },
        supportingContent = detail?.let { text -> { Text(text) } },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (original) Text(L10n.text("原轮次"), style = MaterialTheme.typography.labelSmall)
                if (selected) Icon(Icons.Filled.Check, contentDescription = L10n.text("当前选择"), tint = MaterialTheme.colorScheme.primary)
            }
        },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = Modifier.selectable(selected, enabled = enabled, role = Role.RadioButton, onClick = choose)
            .padding(horizontal = 8.dp).alpha(if (enabled) 1f else 0.55f),
    )
}
