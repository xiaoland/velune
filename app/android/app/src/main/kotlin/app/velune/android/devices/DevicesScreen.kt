package app.velune.android

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.remote.ControllerPhase
import app.velune.bindings.remote.DeviceContact
import app.velune.bindings.remote.DeviceMember
import app.velune.bindings.remote.PairingPhase
import app.velune.bindings.remote.PendingStatus
import app.velune.bindings.remote.RemoteServiceSnapshot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

data class DeviceSummary(
    val peerId: String, val name: String, val status: DeviceStatus, val confirmed: Boolean,
    val enabled: Boolean = true,
    val requestSummary: String? = null,
    val searchName: String = name,
    val trusted: Boolean = false,
    val hostsSessions: Boolean = true,
) {
    val canOpenSessions get() = hostsSessions && confirmed && enabled
}

data class DeviceStatus(val text: String, val tone: Tone, val detail: String? = null)

class DevicesActions(
    val back: () -> Unit, val open: (String) -> Unit, val add: () -> Unit,
    val remove: (DeviceSummary) -> Unit, val toggle: (DeviceSummary, Boolean) -> Unit = { _, _ -> },
    val telemetry: (String) -> Unit = {},
    val agents: ((String) -> Unit)? = null,
    val portForwards: ((String?) -> Unit)? = null,
)

@Composable
fun DevicesScreen(
    hub: DeviceHub, back: () -> Unit, open: (String) -> Unit, add: () -> Unit,
    telemetry: (String) -> Unit,
    portForwards: (String?) -> Unit,
    workspace: ((String) -> DeviceWorkspace)? = null,
) {
    val state by hub.state.collectAsState()
    val failure by hub.failure.collectAsState()
    val scope = rememberCoroutineScope()
    var removing by rememberSaveable { mutableStateOf<String?>(null) }
    var inspecting by rememberSaveable { mutableStateOf<String?>(null) }
    var pending by remember { mutableStateOf(emptySet<String>()) }
    var actionFailures by remember { mutableStateOf(emptyMap<String, Pair<String, () -> Unit>>()) }
    fun change(device: DeviceSummary, action: String, operation: suspend () -> Unit) {
        if (device.peerId in pending) return
        pending = pending + device.peerId
        actionFailures = actionFailures - device.peerId
        scope.launch {
            try {
                operation()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                actionFailures = actionFailures + (device.peerId to (
                    L10n.text("无法{0}“{1}”：{2}", action, device.name, error.describe()) to { change(device, action, operation) }
                ))
            } finally {
                pending = pending - device.peerId
            }
        }
    }
    val devices = state?.let { snapshot ->
        managedDevices(snapshot.members, snapshot.contacts) { deviceSummary(snapshot, it) }
    }
    DevicesContent(devices, failure, DevicesActions(back, open, add, remove = { removing = it.peerId }, toggle = { device, enabled ->
        change(device, if (enabled) L10n.text("启用") else L10n.text("停用")) { hub.setEnabled(device.peerId, enabled) }
    }, telemetry = telemetry, agents = { inspecting = it }, portForwards = portForwards), pending, actionFailures) {
        state?.let {
            DevicePairing(hub, it)
            SettingsDivider(16)
            SettingsLink(
                L10n.text("端口转发"),
                if (it.portForwards.isEmpty()) null else L10n.text("正在转发 {value} 个端口", it.portForwards.size),
            ) { portForwards(null) }
        }
    }
    devices?.firstOrNull { it.peerId == inspecting && it.canOpenSessions }?.let { device ->
        if (workspace != null) DeviceExecutableSettings(workspace(device.peerId)) { inspecting = null }
    }
    devices?.firstOrNull { it.peerId == removing }?.let { device ->
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text(L10n.text("移除“{value}”？", device.name)) },
            text = { Text(L10n.text("本机将撤销对它的信任并断开连接。双方将无法再互相管理遥测设置。已复制的认证信息会保留。")) },
            confirmButton = {
                TextButton(onClick = {
                    removing = null
                    change(device, L10n.text("移除")) { hub.forget(device.peerId) }
                }) { Text(L10n.text("移除")) }
            },
            dismissButton = { TextButton(onClick = { removing = null }) { Text(L10n.text("取消")) } },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DevicesContent(
    devices: List<DeviceSummary>?, failure: String?, actions: DevicesActions,
    pending: Set<String> = emptySet(), actionFailures: Map<String, Pair<String, () -> Unit>> = emptyMap(),
    pairing: @Composable () -> Unit = {},
) {
    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = { IconButton(onClick = actions.back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) } },
                title = { Text(L10n.text("设备")) },
            )
        },
        floatingActionButton = {
            if (devices != null && failure == null) ExtendedFloatingActionButton(
                onClick = actions.add,
                modifier = Modifier.semantics { contentDescription = L10n.text("添加设备") },
                icon = { Icon(Icons.Filled.Add, contentDescription = null) },
                text = { Text(L10n.text("添加设备")) },
            )
        },
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            when {
                failure != null -> EmptyState(Icons.Outlined.ErrorOutline, L10n.text("远程控制没有启动"), failure)
                devices == null -> CircularProgressIndicator(Modifier.align(Alignment.Center))
                else -> LazyColumn(
                    Modifier.fillMaxSize(), contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 100.dp),
                ) {
                    item(key = "pairing") { SettingsGroup(L10n.text("本机")) { pairing() } }
                    item(key = "devices") { SectionHeader(L10n.text("已配对设备")) }
                    if (devices.isEmpty()) item {
                        SettingsGroup {
                            ListItem(
                                colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
                                headlineContent = { Text(L10n.text("还没有配对设备")) },
                                supportingContent = { Text(L10n.text("创建邀请，或选择“添加设备”扫描另一台设备的二维码。")) },
                            )
                        }
                    }
                    items(devices, key = { it.peerId }) { device ->
                        Box(Modifier.padding(vertical = 4.dp)) {
                            SettingsGroup { DeviceRow(device, actions, device.peerId in pending, actionFailures[device.peerId]) }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DeviceRow(device: DeviceSummary, actions: DevicesActions, busy: Boolean, failure: Pair<String, () -> Unit>? = null) {
    var menu by remember { mutableStateOf(false) }
    ListItem(
        colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        leadingContent = { Icon(Icons.Outlined.Devices, contentDescription = null) },
        headlineContent = { Text(device.name) },
        supportingContent = {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (busy) CircularProgressIndicator(Modifier.size(12.dp), strokeWidth = 2.dp) else StatusDot(device.status.tone)
                    Text(if (busy) L10n.text("正在更新…") else device.status.text, modifier = Modifier.padding(start = 6.dp * LocalAppearance.current.spacingScale))
                }
                device.requestSummary?.let { Text(it) }
                failure?.let { (message, retry) ->
                    Text(message, color = MaterialTheme.colorScheme.error)
                    TextButton(onClick = retry, enabled = !busy) { Text(L10n.text("重试")) }
                }
            }
        },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (device.confirmed) Switch(
                    checked = device.enabled, enabled = !busy,
                    onCheckedChange = { actions.toggle(device, it) },
                    modifier = Modifier.semantics { contentDescription = L10n.text("启用 {value}", device.name) },
                )
                Box {
                    IconButton(onClick = { menu = true }, enabled = !busy) { Icon(Icons.Filled.MoreVert, contentDescription = L10n.text("{value}的更多操作", device.name)) }
                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                        if (device.canOpenSessions) {
                            DropdownMenuItem(text = { Text(L10n.text("查看会话")) }, onClick = { menu = false; actions.open(device.peerId) })
                            actions.agents?.let { agents ->
                                DropdownMenuItem(text = { Text(L10n.text("代理")) }, onClick = { menu = false; agents(device.peerId) })
                            }
                        }
                        if (device.trusted && device.enabled && device.confirmed) actions.portForwards?.let { ports ->
                            DropdownMenuItem(text = { Text(L10n.text("端口转发")) }, onClick = { menu = false; ports(device.peerId) })
                        }
                        if (device.trusted && device.enabled) DropdownMenuItem(text = { Text(L10n.text("遥测")) }, onClick = { menu = false; actions.telemetry(device.peerId) })
                        DropdownMenuItem(text = { Text(L10n.text("移除此设备")) }, onClick = { menu = false; actions.remove(device) })
                    }
                }
            }
        },
        modifier = Modifier.combinedClickable(enabled = !busy, onClick = {
            when {
                device.canOpenSessions -> actions.open(device.peerId)
                device.trusted && device.enabled -> actions.telemetry(device.peerId)
                else -> menu = true
            }
        }, onLongClick = { menu = true }).padding(vertical = 4.dp * LocalAppearance.current.spacingScale),
    )
}

internal data class DeviceLabel(val name: String, val shortId: String?) {
    val text get() = if (shortId == null) name else L10n.text("{0}（{1}）", name, shortId)
}

internal fun deviceLabel(
    peerId: String,
    name: String,
    contacts: List<DeviceContact>,
    additional: Map<String, String> = emptyMap(),
): DeviceLabel {
    fun normalized(value: String) = value.trim().ifEmpty { L10n.text("未命名设备") }
    val title = normalized(name)
    fun conflicts(id: String, other: String) = id != peerId && normalized(other) == title
    val duplicate = contacts.any { conflicts(it.peerId, it.name) } || additional.any { (id, other) -> conflicts(id, other) }
    return DeviceLabel(title, if (duplicate) peerId.take(8) else null)
}

internal fun managedDevices(
    members: List<DeviceMember>, contacts: List<DeviceContact>, describe: (DeviceContact) -> DeviceSummary,
): List<DeviceSummary> {
    val names = members.associate { it.peerId to it.name }
    val byId = contacts.associateBy { it.peerId }
    val ids = contacts.filter { it.hostsSessions }.mapTo(linkedSetOf()) { it.peerId } + names.keys
    return ids.map { id ->
        val contact = byId[id]
        val label = deviceLabel(id, names[id] ?: checkNotNull(contact).name, contacts, names)
        if (contact != null) {
            val summary = describe(contact)
            summary.copy(
                name = label.text, searchName = label.name, trusted = id in names, hostsSessions = contact.hostsSessions,
                status = if (contact.hostsSessions || contact.paused) summary.status else trustedStatus(),
            )
        } else {
            DeviceSummary(id, label.text, trustedStatus(), confirmed = false, searchName = label.name,
                trusted = true, hostsSessions = false)
        }
    }
}

private fun trustedStatus() = DeviceStatus(L10n.text("已信任，可管理遥测"), Tone.Neutral)

fun deviceSummary(state: RemoteServiceSnapshot, contact: DeviceContact, path: String? = null): DeviceSummary {
    val label = deviceLabel(contact.peerId, contact.name, state.contacts)
    return DeviceSummary(
        contact.peerId, label.text, deviceStatus(state, contact, path), contact.confirmation is ContactConfirmation.Confirmed,
        enabled = !contact.paused, requestSummary = requestSummary(state, contact.peerId), searchName = label.name,
    )
}

private fun requestSummary(state: RemoteServiceSnapshot, peer: String): String? {
    val requests = state.pending.filter { it.peerId == peer }
    val completed = requests.count { it.status == PendingStatus.COMPLETED }
    val failed = requests.count { it.status == PendingStatus.BUSINESS_FAILED }
    val unresolved = requests.size - completed - failed
    return listOfNotNull(
        L10n.text("恢复确认 {value} 项已完成", completed.toString()).takeIf { completed > 0 },
        L10n.text("恢复确认 {value} 项失败", failed.toString()).takeIf { failed > 0 },
        L10n.text("{value} 项待确认", unresolved.toString()).takeIf { unresolved > 0 },
    ).joinToString(L10n.text("，")).ifEmpty { null }
}

fun deviceStatus(state: RemoteServiceSnapshot, contact: DeviceContact, path: String? = null): DeviceStatus {
    state.outgoingPairings.firstOrNull { it.peerId == contact.peerId }?.takeIf { it.phase != PairingPhase.GRANTED }?.let {
        return when (it.phase) {
            PairingPhase.AWAITING_READY, PairingPhase.AWAITING_APPROVAL -> DeviceStatus(L10n.text("等待对方允许，核对码 {value}", grouped(it.verificationCode.orEmpty())), Tone.Attention)
            PairingPhase.REJECTED -> DeviceStatus(L10n.text("对方已拒绝"), Tone.Negative)
            PairingPhase.EXPIRED -> DeviceStatus(L10n.text("邀请已过期"), Tone.Negative)
            PairingPhase.DISCONNECTED -> DeviceStatus(L10n.text("配对时连接中断"), Tone.Negative)
            PairingPhase.GRANTED -> DeviceStatus("", Tone.Neutral)
        }
    }
    if (contact.confirmation is ContactConfirmation.Pending) return DeviceStatus(L10n.text("等待对方允许"), Tone.Attention)
    if (contact.paused) return DeviceStatus(L10n.text("已停用"), Tone.Neutral)
    val controller = state.controllers.firstOrNull { it.peerId == contact.peerId } ?: return DeviceStatus(L10n.text("未连接"), Tone.Neutral)
    return when (controller.phase) {
        ControllerPhase.CONNECTED -> DeviceStatus(path?.let { L10n.text("已连接，路径：{value}", it) } ?: L10n.text("已连接"), Tone.Positive)
        ControllerPhase.CONNECTING, ControllerPhase.DISCOVERING -> DeviceStatus(L10n.text("正在连接"), Tone.Attention)
        ControllerPhase.RECOVERING -> DeviceStatus(L10n.text("正在重新连接"), Tone.Attention)
        ControllerPhase.SUSPENDED, ControllerPhase.DISCONNECTED -> DeviceStatus(L10n.text("未连接"), Tone.Neutral)
        ControllerPhase.BLOCKED -> DeviceStatus(remoteAccessBlock(controller.errorCode, controller.errorDetail)?.label ?: controller.errorCode?.let { L10n.text("无法连接（{value}）", it) } ?: L10n.text("无法连接"), Tone.Negative)
    }
}

fun grouped(code: String): String = if (code.length == 8) code.take(4) + " " + code.takeLast(4) else code
