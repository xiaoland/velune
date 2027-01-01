package app.velune.android

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import app.velune.bindings.resourceHookEvents
import app.velune.bindings.resourceHookUsesMatcher
import app.velune.bindings.conversation.RuntimeResourceKind

internal typealias DraftChange = ((TemplateDraft) -> TemplateDraft) -> Unit

private val fieldPadding = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp)

/** The text lives in the field while typing and follows the draft when it is reverted or replaced. */
@Composable
internal fun DraftField(
    label: String,
    value: String,
    enabled: Boolean,
    onChange: (String) -> Unit,
    modifier: Modifier = fieldPadding,
    minLines: Int = 1,
    placeholder: String? = null,
    supporting: String? = null,
    mono: Boolean = false,
    masked: Boolean = false,
    number: Boolean = false,
    isError: Boolean = false,
) {
    var local by remember { mutableStateOf(value) }
    LaunchedEffect(value) { if (value != local) local = value }
    OutlinedTextField(
        value = local,
        onValueChange = { local = it; onChange(it) },
        modifier = modifier,
        enabled = enabled,
        label = { Text(label) },
        placeholder = placeholder?.let { { Text(it) } },
        supportingText = supporting?.let { { Text(it) } },
        minLines = minLines,
        singleLine = minLines == 1,
        isError = isError,
        textStyle = if (mono) MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace) else MaterialTheme.typography.bodyLarge,
        visualTransformation = if (masked) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = if (number) KeyboardOptions(keyboardType = KeyboardType.Number) else KeyboardOptions.Default,
    )
}

@Composable
internal fun ChoiceRow(title: String, options: List<Pair<String, Boolean>>, enabled: Boolean, select: (Int) -> Unit) {
    Column(fieldPadding, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(title, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            options.forEachIndexed { index, (name, selected) ->
                FilterChip(selected = selected, enabled = enabled, onClick = { select(index) }, label = { Text(name) })
            }
        }
    }
}

@Composable
internal fun SwitchRow(label: String, checked: Boolean, enabled: Boolean, change: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge)
        Switch(checked = checked, onCheckedChange = change, enabled = enabled)
    }
}

internal fun LazyListScope.kindFields(
    draft: TemplateDraft,
    enabled: Boolean,
    change: DraftChange,
    skillNames: List<String>,
    mcp: @Composable () -> Unit,
) {
    when (draft.kind) {
        RuntimeResourceKind.USER_INSTRUCTIONS -> {
            item(key = "body") {
                DraftField(
                    L10n.text("用户指令"), draft.body, enabled, { change { d -> d.copy(body = it) } },
                    modifier = fieldPadding.fillParentMaxHeight(0.75f), minLines = 5,
                )
            }
        }
        RuntimeResourceKind.PATH_RULES, RuntimeResourceKind.OUTPUT_STYLES, RuntimeResourceKind.COMMAND_POLICIES -> {
            if (draft.kind == RuntimeResourceKind.PATH_RULES) {
                item(key = "pattern") {
                    DraftField(L10n.text("文件匹配模式"), draft.pattern, enabled, { change { d -> d.copy(pattern = it) } },
                        placeholder = "src/**/*.ts", mono = true)
                }
            }
            item(key = "body") {
                val policy = draft.kind == RuntimeResourceKind.COMMAND_POLICIES
                DraftField(if (policy) "Codex .rules" else draft.kind.title(), draft.body, enabled, { change { d -> d.copy(body = it) } },
                    supporting = if (policy) L10n.text("规则可以允许命令免审批执行，请先审阅。") else null, mono = policy, minLines = 10)
            }
        }
        RuntimeResourceKind.HOOKS -> hookFields(draft, enabled, change)
        RuntimeResourceKind.COMMANDS -> {
            item(key = "description") { DraftField(L10n.text("描述"), draft.description, enabled, { change { d -> d.copy(description = it) } }) }
            item(key = "hint") {
                DraftField(L10n.text("参数提示"), draft.argumentHint, enabled, { change { d -> d.copy(argumentHint = it) } },
                    placeholder = L10n.text("例如 [文件]，可选"))
            }
            item(key = "body") { DraftField(L10n.text("命令内容"), draft.body, enabled, { change { d -> d.copy(body = it) } }, minLines = 8) }
        }
        RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS -> subagentFields(draft, enabled, change, skillNames)
        RuntimeResourceKind.MCP_SERVERS -> item(key = "mcp") { mcp() }
        RuntimeResourceKind.SKILLS -> skillFileFields(draft, enabled, change)
    }
}

private fun LazyListScope.hookFields(draft: TemplateDraft, enabled: Boolean, change: DraftChange) {
    item(key = "event") {
        var expanded by remember { mutableStateOf(false) }
        Box(fieldPadding) {
            OutlinedButton(enabled = enabled, onClick = { expanded = true }) {
                Text(L10n.text("触发事件") + "  " + draft.hookEvent)
            }
            DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                for (event in remember { resourceHookEvents() }) {
                    DropdownMenuItem(text = { Text(event) }, onClick = {
                        expanded = false
                        change { d -> d.copy(hookEvent = event, hookMatcher = if (resourceHookUsesMatcher(event)) d.hookMatcher else "") }
                    })
                }
            }
        }
    }
    if (resourceHookUsesMatcher(draft.hookEvent)) {
        item(key = "matcher") {
            DraftField(L10n.text("匹配工具名"), draft.hookMatcher, enabled, { change { d -> d.copy(hookMatcher = it) } },
                placeholder = L10n.text("可选，正则表达式"), mono = true)
        }
    }
    item(key = "timeout") {
        DraftField(L10n.text("超时（秒）"), draft.timeout, enabled, { change { d -> d.copy(timeout = it) } },
            placeholder = L10n.text("可选"), number = true, isError = draft.timeout.isNotBlank() && (draft.timeoutSeconds ?: 0u) == 0u)
    }
    item(key = "body") {
        DraftField(L10n.text("自动执行的命令"), draft.body, enabled, { change { d -> d.copy(body = it) } },
            supporting = L10n.text("启用后，代理可自动执行命令。Codex 需要先在 /hooks 中确认信任。"), mono = true, minLines = 6)
    }
}

private val efforts = listOf("", "none", "minimal", "low", "medium", "high", "xhigh", "max")

private fun LazyListScope.subagentFields(draft: TemplateDraft, enabled: Boolean, change: DraftChange, skillNames: List<String>) {
    item(key = "description") {
        DraftField(L10n.text("描述"), draft.description, enabled, { change { d -> d.copy(description = it) } }, minLines = 2)
    }
    item(key = "model") {
        val sources = listOf(
            ModelSource.INHERIT to L10n.text("沿用父会话"),
            ModelSource.NATIVE to L10n.text("原生模型 ID"),
            ModelSource.VELUNE to L10n.text("Velune 模型"),
        )
        Column {
            ChoiceRow(L10n.text("模型"), sources.map { it.second to (it.first == draft.modelSource) }, enabled) { index ->
                change { d -> d.copy(modelSource = sources[index].first) }
            }
            if (draft.modelSource == ModelSource.NATIVE) {
                DraftField(L10n.text("模型 ID"), draft.model, enabled, { change { d -> d.copy(model = it) } })
            }
            if (draft.modelSource == ModelSource.VELUNE) {
                DraftField(L10n.text("模型 ID"), draft.veluneModel, enabled, { change { d -> d.copy(veluneModel = it) } },
                    supporting = L10n.text("此模型用于经 Velune 网关执行的轮次。"))
            }
        }
    }
    item(key = "effort") {
        val values = if (draft.effort in efforts) efforts else efforts + draft.effort
        ChoiceRow(L10n.text("推理强度"), values.map { (it.ifEmpty { L10n.text("不指定") }) to (it == draft.effort) }, enabled) { index ->
            change { d -> d.copy(effort = values[index]) }
        }
    }
    item(key = "tools") {
        DraftField(L10n.text("工具"), draft.tools, enabled, { change { d -> d.copy(tools = it) } }, placeholder = L10n.text("以逗号分隔，可选"))
    }
    item(key = "skills") {
        val names = skillNames + draft.skills.filter { it !in skillNames }.sorted()
        Column(fieldPadding) {
            Text(L10n.text("技能"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (names.isEmpty()) Text(L10n.text("资源库中还没有技能"), style = MaterialTheme.typography.bodyMedium)
            names.forEach { name ->
                SwitchRow(
                    if (name in skillNames) name else L10n.text("{value}（不在资源库中）", name), name in draft.skills, enabled,
                ) { on -> change { d -> d.copy(skills = if (on) d.skills + name else d.skills - name) } }
            }
        }
    }
    item(key = "body") { DraftField(L10n.text("指令"), draft.body, enabled, { change { d -> d.copy(body = it) } }, minLines = 8) }
}

private fun LazyListScope.skillFileFields(draft: TemplateDraft, enabled: Boolean, change: DraftChange) {
    item(key = "files-title") { SectionHeader(L10n.text("技能文件")) }
    itemsIndexed(draft.skillFiles, key = { index, _ -> "file/$index" }) { index, file ->
        fun replace(update: (DraftSkillFile) -> DraftSkillFile) =
            change { d -> d.copy(skillFiles = d.skillFiles.mapIndexed { i, old -> if (i == index) update(old) else old }) }
        Column(fieldPadding, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            DraftField(L10n.text("文件路径"), file.path, enabled, { replace { f -> f.copy(path = it) } }, modifier = Modifier.fillMaxWidth(), mono = true)
            if (file.text != null) {
                DraftField(L10n.text("内容"), file.text, enabled, { replace { f -> f.copy(text = it) } }, modifier = Modifier.fillMaxWidth(), minLines = 6, mono = true)
            } else {
                Text(L10n.text("二进制文件（{value} 字节）", file.bytes.size), style = MaterialTheme.typography.bodyMedium)
            }
            SwitchRow(L10n.text("可执行"), file.executable, enabled) { on -> replace { f -> f.copy(executable = on) } }
            OutlinedButton(
                onClick = { change { d -> d.copy(skillFiles = d.skillFiles.filterIndexed { i, _ -> i != index }) } },
                enabled = enabled,
            ) { Text(L10n.text("移除文件")) }
        }
    }
    item(key = "files-add") {
        OutlinedButton(
            onClick = { change { d -> d.copy(skillFiles = d.skillFiles + DraftSkillFile.text(L10n.text("新文件.md"), "")) } },
            enabled = enabled, modifier = fieldPadding,
        ) { Text(L10n.text("添加文件")) }
    }
}

/** MCP servers: a form and a JSON view over one draft; the JSON rules are Rust's, an unfinished text only blocks saving. */
@Composable
internal fun McpEditor(
    edit: LibraryEdit,
    enabled: Boolean,
    change: DraftChange,
    setInvalidJson: (String?) -> Unit,
) {
    val draft = edit.draft
    var showJson by rememberSaveable { mutableStateOf(edit.invalidJson != null) }
    var reveal by rememberSaveable { mutableStateOf(false) }
    Column {
        ChoiceRow(
            L10n.text("编辑方式"), listOf(L10n.text("表单") to !showJson, "JSON" to showJson),
            enabled = enabled,
        ) { index ->
            if (index == 1 || edit.invalidJson == null) showJson = index == 1
        }
        if (showJson) McpJsonEditor(edit, enabled, change, setInvalidJson)
        else {
            val transports = listOf(L10n.text("本地进程（stdio）") to !draft.isHttp, "HTTP" to draft.isHttp)
            ChoiceRow(L10n.text("传输"), transports, enabled) { index -> change { d -> d.copy(isHttp = index == 1) } }
            if (draft.isHttp) {
                DraftField(L10n.text("地址"), draft.url, enabled, { change { d -> d.copy(url = it) } })
            } else {
                DraftField(L10n.text("命令"), draft.command, enabled, { change { d -> d.copy(command = it) } }, mono = true)
                DraftField(L10n.text("参数（每行一个）"), draft.arguments, enabled, { change { d -> d.copy(arguments = it) } }, minLines = 3, mono = true)
                DraftField(L10n.text("工作目录"), draft.cwd, enabled, { change { d -> d.copy(cwd = it) } }, placeholder = L10n.text("可选，绝对路径"))
            }
            Text(
                if (draft.isHttp) L10n.text("请求头") else L10n.text("环境变量"), style = MaterialTheme.typography.titleSmall,
                modifier = Modifier.padding(start = 16.dp, top = 8.dp),
            )
            draft.pairs.forEachIndexed { index, pair ->
                Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                    DraftField(L10n.text("名称"), pair.key, enabled, { value ->
                        change { d -> d.copy(pairs = d.pairs.mapIndexed { i, p -> if (i == index) p.copy(key = value) else p }) }
                    }, modifier = Modifier.weight(1f).padding(vertical = 4.dp))
                    DraftField(L10n.text("值"), pair.value, enabled, { value ->
                        change { d -> d.copy(pairs = d.pairs.mapIndexed { i, p -> if (i == index) p.copy(value = value) else p }) }
                    }, modifier = Modifier.weight(1f).padding(start = 8.dp, top = 4.dp, bottom = 4.dp), masked = !reveal)
                    IconButton(onClick = { change { d -> d.copy(pairs = d.pairs.filterIndexed { i, _ -> i != index }) } }, enabled = enabled) {
                        Icon(Icons.Filled.Delete, contentDescription = L10n.text("移除"))
                    }
                }
            }
            Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedButton(onClick = { change { d -> d.copy(pairs = d.pairs + DraftPair("", "")) } }, enabled = enabled) { Text(L10n.text("添加")) }
                Text(L10n.text("显示值"), style = MaterialTheme.typography.bodyMedium)
                Switch(checked = reveal, onCheckedChange = { reveal = it })
            }
            DraftField(
                L10n.text("超时（秒）"), draft.timeout, enabled, { change { d -> d.copy(timeout = it) } },
                placeholder = L10n.text("可选"), number = true, isError = draft.timeout.isNotBlank() && draft.timeoutSeconds == null,
            )
        }
    }
}

@Composable
private fun McpJsonEditor(edit: LibraryEdit, enabled: Boolean, change: DraftChange, setInvalidJson: (String?) -> Unit) {
    val initial = remember { edit.invalidJson ?: edit.draft.mcpJson() }
    var rejection by remember {
        mutableStateOf((edit.invalidJson?.let { edit.draft.applyMcpJson(it) } as? McpJsonApplication.Rejected)?.reason)
    }
    var ignored by remember { mutableStateOf(emptyList<String>()) }
    DraftField(
        L10n.text("MCP 声明 JSON"), initial, enabled, { text ->
            when (val result = edit.draft.applyMcpJson(text)) {
                is McpJsonApplication.Applied -> {
                    change { result.draft }
                    setInvalidJson(null)
                    rejection = null
                    ignored = result.ignored
                }
                is McpJsonApplication.Rejected -> {
                    setInvalidJson(text)
                    rejection = result.reason
                }
            }
        },
        minLines = 8, mono = true,
        supporting = rejection?.let(L10n::diagnostic) ?: L10n.text("可粘贴单个服务器声明。JSON 中的环境变量和请求头可能包含密钥。"),
        isError = rejection != null,
    )
    if (ignored.isNotEmpty()) {
        Text(L10n.text("已忽略不支持的字段：{value}", ignored.joinToString(L10n.text("、"))), style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}
