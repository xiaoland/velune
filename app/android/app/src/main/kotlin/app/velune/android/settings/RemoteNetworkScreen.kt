package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.outlined.Undo
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material3.Button
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.remote.FacilityKind
import app.velune.bindings.remote.FacilityReachability
import app.velune.bindings.remote.FacilityStatus
import app.velune.bindings.remote.NetworkApplicationPhase
import app.velune.bindings.remote.NetworkState
import app.velune.bindings.remote.RelayCandidateSource
import app.velune.bindings.remote.RelayCandidateStatus

enum class NetworkPage { Relays, Credentials, Diagnostics }

class RemoteNetworkActions(
    val back: () -> Unit,
    val editRelay: (String) -> Unit,
    val addRelay: () -> Unit,
    val removeRelay: (String) -> Unit,
    val setBuiltIn: (Boolean) -> Unit,
    val addCredential: () -> Unit,
    val updateCredential: (String, (RelayAccessDraft) -> RelayAccessDraft) -> Unit,
    val dropCredential: (String) -> Unit,
    val saveCredentials: () -> Unit,
    val discardCredentials: () -> Unit,
    val retry: () -> Unit,
    val reload: () -> Unit,
)

@Composable
fun RemoteNetworkScreen(hub: DeviceHub, entry: NetworkPage, back: () -> Unit) {
    val scope = rememberCoroutineScope()
    val remote by hub.state.collectAsState()
    val settings = remember(hub, scope) { RemoteNetworkEditor(hub, scope) }

    LaunchedEffect(settings) { settings.reload() }
    DisposableEffect(settings) { onDispose { settings.close() } }

    RemoteNetworkContent(
        entry = entry,
        status = remote?.network ?: settings.loaded,
        loaded = settings.loaded != null,
        relay = settings.relay,
        credentials = settings.credentials,
        busy = settings.busy,
        busyAction = settings.busyAction,
        failure = settings.failure,
        actions = RemoteNetworkActions(
            back = { if (!settings.busy) back() },
            editRelay = settings::editRelay,
            addRelay = settings::addRelay,
            removeRelay = settings::removeRelay,
            setBuiltIn = settings::setBuiltIn,
            addCredential = settings::addCredential,
            updateCredential = settings::updateCredential,
            dropCredential = settings::dropCredential,
            saveCredentials = settings::saveCredentials,
            discardCredentials = settings::discardCredentials,
            retry = settings::retry,
            reload = { settings.reload(manual = true) },
        ),
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RemoteNetworkContent(
    status: NetworkState?,
    loaded: Boolean,
    relay: String,
    credentials: List<RelayAccessDraft>,
    busy: Boolean,
    busyAction: String? = null,
    failure: String?,
    actions: RemoteNetworkActions,
    entry: NetworkPage = NetworkPage.Relays,
) {
    val spacing = LocalAppearance.current.spacingScale
    var page by remember(entry) { mutableStateOf(entry) }
    var addingRelay by remember { mutableStateOf(false) }
    var removingRelay by remember { mutableStateOf<String?>(null) }
    var addingSubmitted by remember { mutableStateOf(false) }
    var discard by remember { mutableStateOf(false) }
    val hasEdits = credentials.any { it.remove || it.token.isNotEmpty() || !it.configured && it.url.isNotBlank() }
    fun returnToParent() {
        if (page == NetworkPage.Credentials) actions.discardCredentials()
        if (page == entry) actions.back() else page = NetworkPage.Relays
    }
    fun leave() {
        if (busy) return
        if (page == NetworkPage.Credentials && hasEdits) discard = true else returnToParent()
    }
    BackHandler(enabled = page != NetworkPage.Relays || busy) { leave() }
    val relays = rememberLazyListState()
    val access = rememberLazyListState()
    val diagnostics = rememberLazyListState()
    val list = when (page) {
        NetworkPage.Relays -> relays
        NetworkPage.Credentials -> access
        NetworkPage.Diagnostics -> diagnostics
    }
    fun showCredentials(index: Int? = null) {
        page = NetworkPage.Credentials
        access.requestScrollToItem(if (index == null) 0 else index + if (failure == null) 1 else 2)
    }
    LaunchedEffect(addingSubmitted, busy) {
        if (addingSubmitted && !busy && failure == null) {
            addingRelay = false
            addingSubmitted = false
        }
    }
    val messages = LocalAppSnackbars.current.state
    LaunchedEffect(failure) {
        if (failure != null && !addingRelay && list.firstVisibleItemIndex > 0) {
            messages.showSnackbar(failure, withDismissAction = true)
        }
    }
    Scaffold(
        topBar = {
            Column {
                TopAppBar(
                    navigationIcon = {
                        IconButton(onClick = ::leave, enabled = !busy) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回"))
                        }
                    },
                    title = { Text(when (page) {
                        NetworkPage.Relays -> L10n.text("连接设置")
                        NetworkPage.Credentials -> L10n.text("中继访问凭据")
                        NetworkPage.Diagnostics -> L10n.text("连接诊断")
                    }) },
                )
            }
        },
    ) { padding ->
        if (!loaded && status == null && failure == null) {
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
            return@Scaffold
        }
        LazyColumn(
            Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding(),
            state = list,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp * spacing),
            verticalArrangement = Arrangement.spacedBy(16.dp * spacing),
        ) {
            failure?.let { error ->
                item(key = "failure") {
                    Surface(
                        color = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                            Icon(Icons.Outlined.ErrorOutline, contentDescription = null, modifier = Modifier.size(18.dp))
                            Text(error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f).padding(start = 8.dp))
                            if (!loaded) TextButton(onClick = actions.reload, enabled = !busy) { Text(L10n.text("重试")) }
                        }
                    }
                }
            }
            if (status != null && (page == NetworkPage.Diagnostics ||
                    page == NetworkPage.Relays && status.phase == NetworkApplicationPhase.FAILED)) {
                item(key = "status") { NetworkStatusCard(status, busy = busy, retrying = busyAction == "retry-network", retry = actions.retry) }
            }
            if (page == NetworkPage.Relays) item(key = "relay") {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp * spacing)) {
                    Text(L10n.text("中继"), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
                    Text(
                        L10n.text("优先直连，需要时从已启用的中继中自动选择。"),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Surface(
                        color = MaterialTheme.colorScheme.surfaceContainerLow,
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        val candidates = status?.relayCandidates.orEmpty()
                        Column {
                            candidates.forEachIndexed { index, candidate ->
                                RelayCandidateRow(
                                    candidate = candidate,
                                    busy = busy || !loaded,
                                    removing = busyAction == "remove-relay:${candidate.url}",
                                    manageCredentials = {
                                        val index = credentials.indexOfFirst { it.url == candidate.url }
                                        showCredentials(index.takeIf { it >= 0 })
                                    },
                                    remove = { removingRelay = candidate.url },
                                )
                                if (index != candidates.lastIndex) HorizontalDivider()
                            }
                        }
                    }
                    status?.saved?.relay?.let { config ->
                        ListItem(
                            headlineContent = { Text(L10n.text("Velune 内置中继")) },
                            trailingContent = {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    if (busyAction == "set-built-in") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                                    Switch(
                                        checked = config.builtIn, onCheckedChange = actions.setBuiltIn, enabled = !busy && loaded,
                                        modifier = Modifier.padding(start = if (busyAction == "set-built-in") 8.dp else 0.dp)
                                            .semantics { contentDescription = L10n.text("Velune 内置中继") },
                                    )
                                }
                            },
                        )
                    }
                    Button(onClick = { addingSubmitted = false; addingRelay = true }, enabled = !busy && loaded) {
                        Icon(Icons.Filled.Add, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text(L10n.text("添加中继"), modifier = Modifier.padding(start = 8.dp))
                    }
                    SettingsGroup {
                        SettingsLink(L10n.text("中继访问凭据"), enabled = !busy && loaded) { showCredentials() }
                        SettingsDivider(16)
                        SettingsLink(L10n.text("连接诊断")) {
                            diagnostics.requestScrollToItem(0)
                            page = NetworkPage.Diagnostics
                        }
                    }
                }
            }
            if (page == NetworkPage.Credentials) item(key = "credentials-header") {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text(L10n.text("访问凭据"), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary, modifier = Modifier.weight(1f))
                        if (credentials.size < 64) {
                            TextButton(onClick = { actions.addCredential(); showCredentials(credentials.size) }, enabled = !busy && loaded) {
                                Icon(Icons.Filled.Add, contentDescription = null, modifier = Modifier.size(16.dp))
                                Text(L10n.text("添加"), modifier = Modifier.padding(start = 4.dp))
                            }
                        }
                    }
                    Text(
                        L10n.text("仅受限中继需要；凭据只发往指定地址，已有令牌不回显，留空即保持。"),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            if (page == NetworkPage.Credentials && credentials.isEmpty()) {
                item(key = "credentials-empty") {
                    Text(
                        L10n.text("未配置访问凭据"),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else if (page == NetworkPage.Credentials) {
                items(credentials, key = { it.id }) { entry ->
                    CredentialCard(
                        entry = entry,
                        busy = busy,
                        onUpdate = { transform -> actions.updateCredential(entry.id, transform) },
                        onDrop = { actions.dropCredential(entry.id) },
                    )
                }
                item(key = "save-credentials") {
                    Button(onClick = actions.saveCredentials, enabled = !busy && loaded && hasEdits) { Text(L10n.text("保存凭据")) }
                }
            }
            if (page == NetworkPage.Diagnostics) {
                status?.facilities?.takeIf { it.isNotEmpty() }?.let { facilities ->
                    item(key = "diagnostics-header") {
                        Text(L10n.text("连接诊断"), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
                    }
                    items(facilities, key = { "${it.kind}:${it.url}" }) { facility -> FacilityRow(facility) }
                }
                item(key = "reload") {
                    TextButton(onClick = { actions.reload() }, enabled = !busy) {
                        if (busyAction == "reload-network") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        else Icon(Icons.Filled.Refresh, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text(L10n.text("重新读取"), modifier = Modifier.padding(start = 6.dp))
                    }
                }
            }
        }
    }

    if (discard) {
        AlertDialog(
            onDismissRequest = { discard = false },
            title = { Text(L10n.text("放弃未保存的凭据？")) },
            text = { Text(L10n.text("新填的令牌和待移除的凭据尚未保存。")) },
            confirmButton = {
                TextButton(onClick = {
                    discard = false
                    returnToParent()
                }) { Text(L10n.text("放弃并返回")) }
            },
            dismissButton = { TextButton(onClick = { discard = false }) { Text(L10n.text("继续编辑")) } },
        )
    }

    if (addingRelay) {
        AlertDialog(
            onDismissRequest = { if (!busy) addingRelay = false },
            title = { Text(L10n.text("添加中继")) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = relay,
                        onValueChange = { addingSubmitted = false; actions.editRelay(it) },
                        isError = addingSubmitted && failure != null,
                        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Uri),
                        label = { Text(L10n.text("服务器地址")) },
                        placeholder = { Text("https://relay.example.com/") },
                        singleLine = true,
                        enabled = !busy,
                    )
                    if (addingSubmitted && failure != null) Text(failure, color = MaterialTheme.colorScheme.error)
                    Text(
                        L10n.text("添加后立即应用，系统只在需要时使用它。"),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = { addingSubmitted = true; actions.addRelay() }, enabled = !busy && relay.isNotBlank()) {
                    if (busyAction == "add-relay") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    else Text(L10n.text("添加"))
                }
            },
            dismissButton = { TextButton(onClick = { addingRelay = false }, enabled = !busy) { Text(L10n.text("取消")) } },
        )
    }

    removingRelay?.let { url ->
        AlertDialog(
            onDismissRequest = { if (!busy) removingRelay = null },
            title = { Text(L10n.text("移除此中继？")) },
            text = { Text(L10n.text("{value}\n\n移除后立即应用。已保存的访问令牌会继续保留，可在高级设置中单独移除。", url)) },
            confirmButton = {
                TextButton(onClick = { removingRelay = null; actions.removeRelay(url) }, enabled = !busy) { Text(L10n.text("移除")) }
            },
            dismissButton = { TextButton(onClick = { removingRelay = null }, enabled = !busy) { Text(L10n.text("取消")) } },
        )
    }
}

@Composable
private fun RelayCandidateRow(
    candidate: RelayCandidateStatus,
    busy: Boolean,
    removing: Boolean,
    manageCredentials: () -> Unit,
    remove: () -> Unit,
) {
    var menu by remember(candidate.url) { mutableStateOf(false) }
    val source = if (candidate.source == RelayCandidateSource.BUILT_IN) L10n.text("Velune 内置") else L10n.text("用户添加")
    val status = when {
        !candidate.enabled -> L10n.text("未启用")
        candidate.reachability == FacilityReachability.CONNECTING -> L10n.text("正在连接")
        candidate.reachability == FacilityReachability.REACHABLE -> L10n.text("可达")
        candidate.reachability == FacilityReachability.UNAVAILABLE -> L10n.text("无法连接")
        candidate.reachability == FacilityReachability.AUTHENTICATION_DENIED -> L10n.text("认证被拒绝")
        else -> L10n.text("已启用")
    }
    ListItem(
        headlineContent = {
            Text(candidate.url.removeSuffix("/"), style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
        },
        supportingContent = {
            Text(
                if (candidate.credentialConfigured) L10n.text("{value}，令牌已保存", source) else source,
                style = MaterialTheme.typography.labelSmall,
            )
        },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (removing) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                else Text(
                    status,
                    style = MaterialTheme.typography.labelMedium,
                    color = if (candidate.enabled && (candidate.reachability == FacilityReachability.UNAVAILABLE || candidate.reachability == FacilityReachability.AUTHENTICATION_DENIED)) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Box {
                    IconButton(onClick = { menu = true }, enabled = !busy) {
                        Icon(Icons.Filled.MoreVert, contentDescription = L10n.text("中继 {value} 的更多操作", candidate.url))
                    }
                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                        DropdownMenuItem(
                            text = { Text(L10n.text("中继访问凭据")) },
                            onClick = { menu = false; manageCredentials() },
                        )
                        if (candidate.source == RelayCandidateSource.ADDED) {
                            DropdownMenuItem(
                                text = { Text(L10n.text("移除中继")) },
                                onClick = { menu = false; remove() },
                            )
                        }
                    }
                }
            }
        },
        colors = androidx.compose.material3.ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
    )
}

@Composable
private fun NetworkStatusCard(state: NetworkState, busy: Boolean, retrying: Boolean, retry: () -> Unit) {
    val (phaseTone, phaseText) = when (state.phase) {
        NetworkApplicationPhase.UNAPPLIED -> Tone.Neutral to L10n.text("设置尚未应用")
        NetworkApplicationPhase.APPLYING -> Tone.Attention to L10n.text("正在应用设置…")
        NetworkApplicationPhase.APPLIED -> Tone.Positive to L10n.text("设置已应用")
        NetworkApplicationPhase.FAILED -> Tone.Negative to (state.errorCode?.let { L10n.text("应用失败（{value}）", it) } ?: L10n.text("应用失败"))
    }
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        shape = RoundedCornerShape(16.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                StatusDot(phaseTone, size = 8.dp)
                Text(phaseText, style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(start = 8.dp).weight(1f))
                if (state.phase == NetworkApplicationPhase.FAILED || state.phase == NetworkApplicationPhase.UNAPPLIED) {
                    TextButton(onClick = retry, enabled = !busy) {
                        if (retrying) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp) else Text(L10n.text("重试"))
                    }
                }
            }
            Text(
                if (state.relayCandidates.any { it.enabled }) L10n.text("优先直连，需要时自动选择中继") else L10n.text("优先直连，目前未启用中继"),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun FacilityRow(facility: FacilityStatus) {
    val kind = if (facility.kind == FacilityKind.HOME_RELAY) L10n.text("中继") else L10n.text("地址查找")
    val (tone, label) = when (facility.reachability) {
        FacilityReachability.UNKNOWN -> Tone.Neutral to L10n.text("待确认")
        FacilityReachability.CONNECTING -> Tone.Attention to L10n.text("连接中")
        FacilityReachability.REACHABLE -> Tone.Positive to L10n.text("可达")
        FacilityReachability.UNAVAILABLE -> Tone.Negative to L10n.text("不可达")
        FacilityReachability.AUTHENTICATION_DENIED -> Tone.Negative to L10n.text("认证被拒")
    }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        StatusDot(tone, size = 7.dp)
        Column(Modifier.weight(1f)) {
            Text(kind, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(facility.url, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Text(label, style = MaterialTheme.typography.labelMedium, color = tone.color())
    }
}

@Composable
private fun CredentialCard(
    entry: RelayAccessDraft,
    busy: Boolean,
    onUpdate: ((RelayAccessDraft) -> RelayAccessDraft) -> Unit,
    onDrop: () -> Unit,
) {
    var showToken by remember(entry.id) { mutableStateOf(false) }
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        shape = RoundedCornerShape(14.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(
                        if (entry.configured) entry.url else L10n.text("新凭据"),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        textDecoration = if (entry.remove) TextDecoration.LineThrough else null,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (entry.configured) {
                        Text(
                            if (entry.remove) L10n.text("保存后将移除此凭据") else L10n.text("已配置令牌"),
                            style = MaterialTheme.typography.labelSmall,
                            color = if (entry.remove) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                if (entry.configured) {
                    IconButton(onClick = { onUpdate { it.copy(remove = !it.remove) } }, enabled = !busy) {
                        Icon(
                            if (entry.remove) Icons.AutoMirrored.Outlined.Undo else Icons.Outlined.DeleteOutline,
                            contentDescription = if (entry.remove) L10n.text("撤销移除") else L10n.text("移除此凭据"),
                        )
                    }
                } else {
                    IconButton(onClick = onDrop, enabled = !busy) {
                        Icon(Icons.Filled.Close, contentDescription = L10n.text("删除此条"))
                    }
                }
            }
            if (!entry.configured) {
                OutlinedTextField(
                    value = entry.url,
                    onValueChange = { value -> onUpdate { it.copy(url = value) } },
                    label = { Text(L10n.text("认证服务地址")) },
                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Uri),
                    placeholder = { Text("https://relay.example.com/") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            if (!entry.remove) {
                OutlinedTextField(
                    value = entry.token,
                    onValueChange = { value -> onUpdate { it.copy(token = value) } },
                    label = { Text(if (entry.configured) L10n.text("新 Bearer 令牌（留空保持）") else L10n.text("Bearer 令牌")) },
                    singleLine = true,
                    enabled = !busy,
                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password),
                    visualTransformation = if (showToken) VisualTransformation.None else PasswordVisualTransformation(),
                    trailingIcon = {
                        IconButton(onClick = { showToken = !showToken }) {
                            Icon(
                                if (showToken) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                                contentDescription = if (showToken) L10n.text("隐藏令牌") else L10n.text("显示令牌"),
                            )
                        }
                    },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
    }
}
