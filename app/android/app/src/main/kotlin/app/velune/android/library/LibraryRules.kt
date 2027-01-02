package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.AssemblyCondition
import app.velune.bindings.application.AssemblyEffect
import app.velune.bindings.application.AssemblyRule
import app.velune.bindings.application.AssemblySource
import app.velune.bindings.application.LoadedMismatch
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.RuntimeModelReadMode
import java.util.UUID
import kotlinx.coroutines.CancellationException

private fun LibraryDevice.kindName(kind: String) =
    catalog?.runtimes?.firstOrNull { it.kind == kind }?.name ?: kind

private fun AssemblyEffect.title() = if (this == AssemblyEffect.ENABLE) L10n.text("启用") else L10n.text("停用")

/** The rules that decide what each session loads, and what the running session actually loaded against them. */
@Composable
internal fun LibraryRulesPage(model: LibraryModel, device: LibraryDevice, route: LibraryRoute, actions: LibraryPageActions) {
    val peer = device.connection.peer
    LaunchedEffect(peer, device.listedNow, device.catalog) { model.loadAssembly(peer) }
    val view = device.assembly
    var showHelp by rememberSaveable(peer) { mutableStateOf(false) }
    if (showHelp) {
        AlertDialog(
            onDismissRequest = { showHelp = false },
            title = { Text(L10n.text("规则说明")) },
            text = { Text(L10n.text("条件越具体的规则越优先，条件同样具体时优先停用。\n\n轻点当前会话的资源可手动覆盖规则，再点一次即可撤销。")) },
            confirmButton = { TextButton(onClick = { showHelp = false }) { Text(L10n.text("好")) } },
        )
    }
    LibraryScaffold(
        L10n.text("装配规则"), actions, busy = device.loading || device.busy, refreshEnabled = device.connected && !device.refreshing, refreshing = device.refreshing,
        extraActions = {
            IconButton(onClick = { actions.navigate(route.copy(rule = "")) }, enabled = device.listedNow) {
                Icon(Icons.Filled.Add, contentDescription = L10n.text("新建装配规则"))
            }
        },
    ) { modifier ->
        LazyColumn(modifier) {
            libraryStatus(model, device)
            if (view == null && device.listedNow) item(key = "loading") {
                ListItem(headlineContent = { Text(L10n.text("正在读取装配规则…")) })
            }
            view?.failure?.let { failure ->
                item(key = "failure") { RuleReadFailure(failure, device.listedNow) { model.loadAssembly(peer) } }
            }
            items(view?.rules.orEmpty(), key = { "rule/${it.id}" }) { rule ->
                ListItem(
                    modifier = Modifier.clickable(role = Role.Button) { actions.navigate(route.copy(rule = rule.id)) },
                    headlineContent = { Text(rule.name) },
                    supportingContent = {
                        Text(L10n.text("{0}：{1}", rule.effect.title(), rule.condition.describe(device::kindName)) + L10n.text("，") + resourceCount(rule.templateIds.size))
                    },
                    trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) },
                )
            }
            if (view != null && view.failure == null && view.rules.isEmpty() && device.listedNow) {
                item(key = "empty") { ListItem(headlineContent = { Text(L10n.text("还没有装配规则")) }) }
            }
            item(key = "help") {
                TextButton(onClick = { showHelp = true }, modifier = Modifier.padding(horizontal = 8.dp)) { Text(L10n.text("规则说明")) }
            }
            if (view == null || (view.loaded.isEmpty() && (view.failure != null || !device.listedNow))) return@LazyColumn
            item(key = "loaded-header") { SectionHeader(L10n.text("当前会话的资源")) }
            val loaded = view.loaded
            if (loaded.isEmpty()) {
                item(key = "loaded-empty") { ListItem(headlineContent = { Text(L10n.text("没有受规则影响的资源")) }) }
            }
            items(loaded, key = { "loaded/${it.templateId}" }) { item ->
                ListItem(
                    modifier = Modifier.clickable(role = Role.Button, enabled = device.listedNow) { model.toggleOverride(peer, item) },
                    headlineContent = { Text(item.name) },
                    supportingContent = {
                        Column {
                            Text(loadedState(item.intended, item.actual))
                            item.note?.let { Text(L10n.text(it), color = MaterialTheme.colorScheme.error) }
                            Text(sourceText(item.source, view.rules), style = MaterialTheme.typography.bodySmall)
                            mismatchText(item.mismatch)?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                        }
                    },
                )
            }
        }
    }
}

internal fun loadedState(intended: Boolean, actual: Boolean?): String {
    val should = if (intended) L10n.text("应加载") else L10n.text("应停用")
    val did = when (actual) {
        null -> L10n.text("代理未上报")
        true -> L10n.text("实际已加载")
        false -> L10n.text("实际未加载")
    }
    return L10n.text("{0}；{1}", should, did)
}

internal fun sourceText(source: AssemblySource, rules: List<AssemblyRule>): String = when (source) {
    is AssemblySource.Rule -> L10n.text("来自规则「{value}」", rules.firstOrNull { it.id == source.ruleId }?.name ?: source.ruleId)
    AssemblySource.Manual -> L10n.text("会话中手动设置")
}

internal fun mismatchText(mismatch: LoadedMismatch): String? = when (mismatch) {
    LoadedMismatch.NONE -> null
    LoadedMismatch.EXPECTED_BUT_ABSENT -> L10n.text("应加载，但代理没有加载")
    LoadedMismatch.PRESENT_BUT_DISABLED -> L10n.text("应停用，但代理仍在加载")
}

private data class RuleDraft(
    val id: String,
    val name: String,
    val effect: AssemblyEffect,
    val condition: AssemblyCondition,
    val templateIds: Set<String>,
) {
    val valid get() = name.isNotBlank() && templateIds.isNotEmpty()
    fun toRule() = AssemblyRule(id, name.trim(), condition, effect, templateIds.sorted())

    companion object {
        fun of(rule: AssemblyRule) = RuleDraft(rule.id, rule.name, rule.effect, rule.condition, rule.templateIds.toSet())
        fun blank(id: String) = RuleDraft(id, "", AssemblyEffect.ENABLE, AssemblyCondition(null, null, null, null, null), emptySet())

        val Saver = listSaver<RuleDraft, String?>(
            save = { draft ->
                with(draft.condition) {
                    listOf(draft.id, draft.name, draft.effect.name, project, agentKind, provider, model, device, runtimeId) + draft.templateIds
                }
            },
            restore = { values ->
                RuleDraft(
                    checkNotNull(values[0]), checkNotNull(values[1]), AssemblyEffect.valueOf(checkNotNull(values[2])),
                    AssemblyCondition(values[3], values[4], values[5], values[6], values[7], values[8]),
                    values.drop(9).filterNotNull().toSet(),
                )
            },
        )
    }
}

@Composable
private fun RuleReadFailure(message: String, enabled: Boolean, retry: () -> Unit) {
    ListItem(
        headlineContent = { Text(message, color = MaterialTheme.colorScheme.error) },
        trailingContent = { TextButton(onClick = retry, enabled = enabled) { Text(L10n.text("重试")) } },
    )
}

@Composable
internal fun LibraryRuleEditorPage(model: LibraryModel, device: LibraryDevice, ruleId: String, actions: LibraryPageActions) {
    val peer = device.connection.peer
    val view = device.assembly
    val existing = view?.rules?.firstOrNull { it.id == ruleId }
    LaunchedEffect(peer, device.listedNow, device.catalog) { if (view == null) model.loadAssembly(peer) }
    if (ruleId.isNotEmpty() && existing == null) {
        LibraryScaffold(L10n.text("装配规则"), actions, busy = device.loading) { modifier ->
            LazyColumn(modifier) {
                libraryStatus(model, device)
                if (device.listedNow) item {
                    if (view == null) ListItem(headlineContent = { Text(L10n.text("正在读取装配规则…")) })
                    else RuleReadFailure(view.failure ?: L10n.text("这项内容已不存在。请刷新后查看最新状态。"), true) {
                        model.loadAssembly(peer)
                    }
                }
            }
        }
        return
    }
    val id = rememberSaveable(peer, ruleId) { existing?.id ?: UUID.randomUUID().toString() }
    val original = remember(id) { existing?.let(RuleDraft::of) ?: RuleDraft.blank(id) }
    var draft by rememberSaveable(id, stateSaver = RuleDraft.Saver) { mutableStateOf(original) }
    val dirty = draft != original
    var confirmDiscard by remember(id) { mutableStateOf(false) }
    val leave: () -> Unit = {
        if (!device.busy) {
            if (dirty) confirmDiscard = true else actions.back()
        }
    }
    BackHandler(enabled = dirty || device.busy, onBack = leave)
    if (confirmDiscard) LibraryDiscardDialog(cancel = { confirmDiscard = false }, discard = actions.back)
    var confirmDelete by remember(peer, ruleId) { mutableStateOf(false) }
    val kind = draft.condition.agentKind
    val pinned = draft.condition.runtimeId
    val runtime = device.catalog?.runtimes?.firstOrNull { if (pinned != null) it.runtimeId == pinned else it.kind == kind }
    val idle = device.listedNow && !device.busy
    val kinds = device.catalog?.runtimes?.map { it.kind }?.distinct().orEmpty()
    var choosingModel by rememberSaveable(id, kind) { mutableStateOf(false) }
    if (choosingModel && idle) {
        RuleModelPicker(model, peer, runtime?.runtimeId, draft.condition.model, dismiss = { choosingModel = false }) { chosen ->
            draft = draft.copy(condition = draft.condition.copy(model = chosen))
            choosingModel = false
        }
    }
    if (confirmDelete && existing != null) {
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            title = { Text(L10n.text("删除“{value}”？", existing.name)) },
            confirmButton = {
                TextButton(enabled = idle, onClick = {
                    confirmDelete = false
                    model.deleteRule(peer, existing.id) { actions.back() }
                }) { Text(L10n.text("删除"), color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = false }) { Text(L10n.text("取消")) } },
        )
    }
    LibraryScaffold(
        if (ruleId.isEmpty()) L10n.text("新建装配规则") else L10n.text("装配规则"), actions, busy = device.busy, back = leave,
        extraActions = {
            if (existing != null) IconButton(onClick = { confirmDelete = true }, enabled = idle) {
                Icon(Icons.Outlined.Delete, L10n.text("删除…"))
            }
        },
        bottomBar = {
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.End) {
                Button(
                    onClick = { model.saveRule(peer, draft.toRule()) { actions.back() } },
                    enabled = idle && dirty && draft.valid,
                ) { Text(L10n.text("保存")) }
            }
        },
    ) { modifier ->
        LazyColumn(modifier) {
            libraryStatus(model, device)
            item(key = "name") {
                DraftField(L10n.text("名称"), draft.name, idle, { draft = draft.copy(name = it) })
            }
            item(key = "effect") {
                ChipRow(L10n.text("效果")) {
                    for (effect in AssemblyEffect.values()) {
                        FilterChip(draft.effect == effect, { draft = draft.copy(effect = effect) }, { Text(effect.title()) }, enabled = idle)
                    }
                }
            }
            item(key = "kind") {
                if (pinned != null) {
                    Text(L10n.text("代理：{value}", device.runtimeName(pinned)))
                } else ChipRow(L10n.text("代理")) {
                    FilterChip(kind == null, { draft = draft.copy(condition = draft.condition.selectKind(null)) }, { Text(L10n.text("不限")) }, enabled = idle)
                    for (each in kinds) {
                        FilterChip(
                            kind == each,
                            { draft = draft.copy(condition = draft.condition.selectKind(each)) },
                            { Text(device.kindName(each)) }, enabled = idle,
                        )
                    }
                }
            }
            if (kind != null || pinned != null || draft.condition.model != null) item(key = "model") {
                ListItem(
                    headlineContent = { Text(L10n.text("模型")) },
                    supportingContent = { Text(draft.condition.model ?: L10n.text("不限")) },
                    trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null) },
                    modifier = Modifier.clickable(enabled = idle, role = Role.Button) { choosingModel = true },
                )
            }
            item(key = "project") {
                DraftField(
                    L10n.text("项目路径"), draft.condition.project.orEmpty(), idle,
                    { draft = draft.copy(condition = draft.condition.copy(project = it.ifBlank { null })) },
                    placeholder = L10n.text("不限"),
                )
            }
            // Provider and device conditions are kept as the host stored them; they are set from the desktop.
            listOfNotNull(
                draft.condition.provider?.let { L10n.text("提供商：{value}", it) },
                draft.condition.device?.let { L10n.text("设备：{value}", it) },
            ).forEach { text -> item(key = "kept/$text") { ListItem(headlineContent = { Text(text) }) } }
            item(key = "templates") { SectionHeader(L10n.text("影响的资源")) }
            val resources = device.catalog?.resources.orEmpty()
            items(resources, key = { "t/${it.id}" }) { resource ->
                val checked = resource.id in draft.templateIds
                ListItem(
                    modifier = Modifier.toggleable(value = checked, enabled = idle, role = Role.Checkbox) { selected ->
                        draft = draft.copy(templateIds = if (selected) draft.templateIds + resource.id else draft.templateIds - resource.id)
                    },
                    headlineContent = { Text(resource.name) },
                    supportingContent = { Text(resource.kind.title()) },
                    leadingContent = { Checkbox(checked, onCheckedChange = null, enabled = idle) },
                )
            }
        }
    }
}

/** A catalog reply belongs to this picker, never to another agent or the list of rules. */
@Composable
private fun RuleModelPicker(
    model: LibraryModel,
    peer: String,
    runtimeId: String?,
    selected: String?,
    dismiss: () -> Unit,
    choose: (String?) -> Unit,
) {
    var attempt by remember { mutableStateOf(0) }
    var catalog by remember(peer, runtimeId) { mutableStateOf<RuntimeModelCatalog?>(null) }
    var failure by remember(peer, runtimeId) { mutableStateOf<String?>(null) }
    LaunchedEffect(peer, runtimeId, attempt) {
        if (runtimeId == null) return@LaunchedEffect
        suspend fun read(mode: RuntimeModelReadMode) {
            try {
                catalog = model.ruleModels(peer, runtimeId, mode)
                failure = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                failure = L10n.text("无法读取模型目录：{value}", e.describe())
            }
        }
        read(if (attempt == 0) RuntimeModelReadMode.AUTOMATIC else RuntimeModelReadMode.REFRESH)
        model.ruleModelChanges(peer).collect { read(RuntimeModelReadMode.OBSERVE) }
    }
    SearchablePickerSheet(
        title = L10n.text("模型"), placeholder = L10n.text("搜索模型或 ID"),
        clear = L10n.text("清除搜索词"), dismiss = dismiss, searchable = !catalog?.lastGood?.models.isNullOrEmpty(),
    ) { query ->
        val options = ruleModelOptions(catalog?.lastGood?.models.orEmpty())
        val error = failure ?: catalog?.failure?.cause?.message
        if (query.isEmpty()) item { PickerRow(L10n.text("不限"), selected == null) { choose(null) } }
        val showSaved = selected != null && selected.contains(query, ignoreCase = true) && options.orEmpty().none { it.id == selected }
        if (selected != null && showSaved) item { PickerRow(selected, selected = true) { choose(selected) } }
        if (runtimeId == null) item { ListItem(headlineContent = { Text(L10n.text("所选代理不可用。")) }) }
        else {
            val caption = catalog.catalogCaption()
            if (error != null) item { RuleReadFailure(failure ?: caption ?: error, true) { attempt++ } }
            else if (caption != null) item { ListItem(headlineContent = { Text(caption) }) }
            val results = options.filter { it.matches(query) }
            items(results, key = { it.id }) { option ->
                PickerRow(option.title, option.id == selected, option.id.takeIf { it != option.title }) { choose(option.id) }
            }
            if (query.isNotBlank() && results.isEmpty() && !showSaved && catalog?.lastGood != null) item {
                ListItem(headlineContent = { Text(L10n.text("没有匹配的模型")) })
            }
        }
    }
}

@Composable
private fun ChipRow(label: String, chips: @Composable () -> Unit) {
    Column(Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) { chips() }
    }
}
