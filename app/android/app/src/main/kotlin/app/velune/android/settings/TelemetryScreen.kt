package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import app.velune.bindings.telemetry.*
import kotlin.math.roundToInt

@Composable
fun TelemetryScreen(hub: DeviceHub, initialPeer: String?, back: () -> Unit) {
    val snapshot by hub.state.collectAsState()
    val targets = snapshot?.let { telemetryTargets(it.members, it.contacts) }.orEmpty()
    var selected by remember { mutableStateOf(initialPeer) }
    val peer = selected
    if (peer != null && peer !in targets) {
        AlertDialog(
            onDismissRequest = back,
            title = { Text(L10n.text("暂时无法连接此设备。")) },
            confirmButton = { TextButton(onClick = back) { Text(L10n.text("返回")) } },
        )
        return
    }
    // A response for a device that was removed or deselected cannot fill a different editor.
    key(peer) {
        val scope = rememberCoroutineScope()
        val editor = remember { TelemetryEditor(hub, scope, peer) }
        LaunchedEffect(editor) {
            editor.reload()
            if (peer == null) editor.observeLocalStatus()
        }
        TelemetryContent(editor, targets, { selected = it }, back)
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun TelemetryContent(
    editor: TelemetryEditor,
    targets: Map<String, String>,
    select: (String?) -> Unit,
    back: () -> Unit,
) {
    val peer = editor.peer
    val name = peer?.let { targets.getValue(it) } ?: L10n.text("本机")
    val editable = !editor.busy && editor.saved != null
    var showHeaders by remember(peer) { mutableStateOf(false) }
    var discard by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun leave(action: () -> Unit) {
        if (!editor.busy || editor.saved == null) {
            if (editor.dirty) discard = action else action()
        }
    }
    BackHandler { leave(back) }
    discard?.let { action ->
        AlertDialog(
            onDismissRequest = { discard = null },
            title = { Text(L10n.text("放弃未保存的遥测设置？")) },
            text = { Text(L10n.text("离开后，本次修改的地址、采样率、认证字段和开关状态将丢失。")) },
            confirmButton = { TextButton(onClick = { discard = null; action() }) { Text(L10n.text("放弃修改")) } },
            dismissButton = { TextButton(onClick = { discard = null }) { Text(L10n.text("继续编辑")) } },
        )
    }
    editor.confirmation?.let { change ->
        ConfirmTelemetryChange(change, name, editor::confirm, editor::cancel)
    }
    Scaffold(topBar = {
        TopAppBar(
            title = { Text(L10n.text("遥测")) },
            navigationIcon = {
                IconButton(onClick = { leave(back) }, enabled = !editor.busy || editor.saved == null) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回"))
                }
            },
            actions = {
                TextButton(onClick = { leave { editor.reload(manual = true) } }, enabled = !editor.busy) {
                    if (editor.busyAction == "reload") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    else Text(L10n.text("重新读取"))
                }
            },
        )
    }) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding()) {
            LazyColumn(Modifier.weight(1f), contentPadding = PaddingValues(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                item {
                    SettingsGroup {
                        if (targets.isNotEmpty()) SettingsChoice(
                            L10n.text("设备"), listOf<String?>(null) + targets.keys, peer,
                            { id -> id?.let(targets::getValue) ?: L10n.text("本机") },
                            enabled = !editor.busy || editor.saved == null,
                        ) { id -> leave { select(id) } }
                        editor.form?.let { form ->
                            if (targets.isNotEmpty()) SettingsDivider(16)
                            SettingsChoice(
                                L10n.text("遥测上报"), TelemetryPreference.entries, form.preference, { it.label() },
                                enabled = editable,
                            ) { editor.edit(form.copy(preference = it)) }
                        }
                    }
                    if (peer != null) {
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Button(onClick = { editor.transfer(TelemetryAction.Push) }, enabled = editable && !editor.dirty) {
                                if (editor.busyAction == "push") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                                else Text(L10n.text("推送本机配置"))
                            }
                            OutlinedButton(onClick = { editor.transfer(TelemetryAction.Pull) },
                                enabled = editable && !editor.dirty && editor.saved?.profile != null) {
                                if (editor.busyAction == "pull") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                                else Text(L10n.text("复制到本机"))
                            }
                        }
                        if (editor.dirty) Text(L10n.text("请先保存或撤销修改，再传送配置。"), style = MaterialTheme.typography.bodySmall)
                        else if (editor.saved != null && editor.saved?.profile == null) {
                            Text(L10n.text("来源设备尚未保存遥测配置"), style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    val status = when {
                        editor.stale -> L10n.text("遥测配置已改变，请重新读取后保存")
                        peer == null -> editor.status?.takeIf { it.revision == editor.saved?.revision || !it.configurationAvailable }?.let(::telemetryStatus)
                        editor.saved?.applied == false -> L10n.text("已保存，尚未应用")
                        editor.saved != null -> L10n.text("已应用")
                        else -> null
                    }
                    if (status != null) Text(
                        status, style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(start = 16.dp, top = 8.dp, end = 16.dp),
                    )
                }
                editor.form?.let { form ->
                    item {
                        SettingsGroup(L10n.text("数据接收端")) {
                            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                OutlinedTextField(form.endpoint, { editor.edit(form.copy(endpoint = it)) }, label = { Text(L10n.text("OTLP/gRPC 地址")) },
                                    singleLine = true, modifier = Modifier.fillMaxWidth(), enabled = editable,
                                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Uri))
                                Text(L10n.text("新链路采样率") + " ${(form.ratio * 100).roundToInt()}%")
                                Slider(form.ratio.toFloat(), { editor.edit(form.copy(ratio = it.toDouble())) }, enabled = editable && form.endpoint.isNotBlank(),
                                    modifier = Modifier.semantics { contentDescription = L10n.text("新链路采样率") })
                            }
                        }
                    }
                    item {
                        SettingsGroup {
                            SettingsLink(
                                if (showHeaders) L10n.text("收起认证字段") else L10n.text("认证字段"),
                                L10n.text("已配置 {value} 项", form.headers.size.toString()),
                            ) { showHeaders = !showHeaders }
                        }
                    }
                    if (showHeaders) items(form.headers, key = { it.id }) { header ->
                        fun update(next: TelemetryHeader) = editor.edit(form.copy(headers = form.headers.map { if (it.id == next.id) next else it }))
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            OutlinedTextField(header.name, { update(header.copy(name = it)) }, label = { Text(L10n.text("Metadata 名称")) },
                                modifier = Modifier.fillMaxWidth(), singleLine = true, enabled = editable)
                            OutlinedTextField(header.value, { update(header.copy(value = it)) }, label = { Text(L10n.text("认证值")) },
                                modifier = Modifier.fillMaxWidth(), visualTransformation = PasswordVisualTransformation(), singleLine = true,
                                enabled = editable, keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password))
                            TextButton(onClick = { editor.edit(form.copy(headers = form.headers - header)) }, enabled = editable) {
                                Text(L10n.text("移除字段"))
                            }
                        }
                    }
                    if (showHeaders && form.headers.size < 16) item {
                        TextButton(onClick = { editor.edit(form.copy(headers = form.headers + TelemetryHeader())) }, enabled = editable) {
                            Text(L10n.text("添加认证字段"))
                        }
                    }
                }
            }
            Column(Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) {
                (editor.failure ?: editor.feedback)?.let { message ->
                    Text(message, style = MaterialTheme.typography.bodyMedium,
                        color = if (editor.failure != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                }
                if (editor.saved != null) FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(onClick = editor::save, enabled = editable && !editor.stale) {
                        if (editor.busyAction == "save" || editor.busyAction == "write") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        else Text(if (peer == null) L10n.text("保存") else L10n.text("保存到设备"))
                    }
                    if (peer == null) OutlinedButton(onClick = editor::sendTest,
                        enabled = editable && !editor.form?.endpoint.isNullOrBlank()) {
                        if (editor.busyAction == "send-test") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        else Text(L10n.text("发送测试事件"))
                    }
                    if (editor.dirty) TextButton(onClick = { leave { editor.reload(manual = true) } }, enabled = editable) {
                        Text(L10n.text("撤销修改"))
                    }
                }
            }
        }
    }
}

@Composable
private fun ConfirmTelemetryChange(change: TelemetryChange, name: String, confirm: () -> Unit, cancel: () -> Unit) {
    val title = when (change.action) {
        TelemetryAction.Edit -> L10n.text("更新“{value}”的遥测设置？", name)
        TelemetryAction.Push -> L10n.text("将本机已保存的配置推送到“{value}”？", name)
        TelemetryAction.Pull -> L10n.text("将“{value}”的配置复制到本机？", name)
    }
    AlertDialog(
        onDismissRequest = cancel,
        title = { Text(title) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                val profile = change.profile
                Text(when {
                    change.action == TelemetryAction.Pull -> L10n.text("复制将覆盖本机接收地址、采样率和认证值，保留已保存的开关状态。")
                    profile == null -> L10n.text("这会清除目标设备的接收地址、采样率和认证信息。")
                    else -> L10n.text("这会覆盖目标设备的接收地址、采样率和认证信息。")
                })
                Text(L10n.text("遥测开关：{0} → {1}", change.destination.preference.label(), change.preference.label()))
                if (profile != null) {
                    Text(profile.endpoint)
                    val authentication = if (profile.headers.isEmpty()) L10n.text("未配置认证") else L10n.text("已配置认证")
                    Text(L10n.text("新链路采样率") + " ${(profile.sampleRatio * 100).roundToInt()}%" + L10n.text("，") + authentication)
                    val host = runCatching { java.net.URI(profile.endpoint).host.orEmpty().removeSurrounding("[", "]") }.getOrNull()
                    if (host == "localhost" || host == "::1" || host?.startsWith("127.") == true) {
                        Text(L10n.text("这是回环地址，请确认接收服务在目标设备上运行。"))
                    }
                }
            }
        },
        confirmButton = { TextButton(onClick = confirm) { Text(L10n.text("确认")) } },
        dismissButton = { TextButton(onClick = cancel) { Text(L10n.text("取消")) } },
    )
}

private fun TelemetryPreference.label() = when (this) {
    TelemetryPreference.UNSET -> L10n.text("未设置")
    TelemetryPreference.OFF -> L10n.text("关")
    TelemetryPreference.ON -> L10n.text("开")
}

private fun telemetryStatus(state: TelemetrySnapshot): String = when {
    state.status == "development_configuration_unavailable" -> L10n.text("开发启动配置不可用，遥测未接入")
    !state.configurationAvailable -> L10n.text("配置无法读取，遥测未启用；原文件已保留")
    !state.applied -> L10n.text("已保存，尚未应用")
    state.rustActiveRevision == null -> L10n.text("已关闭")
    state.rustExport.lastTransportResult == "transport_error" || state.nativeExport.lastTransportResult == "transport_error" -> L10n.text("已应用，导出失败")
    state.developmentOverride -> L10n.text("已应用开发启动配置")
    else -> L10n.text("已应用配置（修订号 {value}）", state.revision.toString())
}
