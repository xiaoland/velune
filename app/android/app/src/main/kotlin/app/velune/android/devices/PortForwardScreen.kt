package app.velune.android

import android.Manifest
import android.content.Intent
import android.provider.Settings
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.remote.PortForward
import app.velune.bindings.remote.PortForwardDirection
import app.velune.bindings.remote.RemoteServiceSnapshot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.launch

internal fun Uri.isLoopbackWebPage(): Boolean =
    (scheme.equals("http", true) || scheme.equals("https", true)) &&
        host?.lowercase() in setOf("localhost", "127.0.0.1", "[::1]", "::1") && userInfo == null

// A browser must not take Velune into the background before the service is running.
private suspend fun DeviceHub.openForwardedPage(url: String, browser: UriHandler, lifecycle: Lifecycle): String? {
    if (withTimeoutOrNull(3_000) { forwardingService.first { it } } != true) {
        return L10n.text("未能在后台保持转发，请返回应用后重试。")
    }
    if (!lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) return null
    return try {
        browser.openUri(url)
        null
    } catch (_: RuntimeException) {
        L10n.text("无法打开浏览器，请复制地址后打开。")
    }
}

@Composable
internal fun rememberMessagePageOpener(
    model: AppViewModel, screen: Screen.Conversation, hub: DeviceHub, browser: UriHandler,
): (String) -> Unit {
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    return remember(screen, browser, lifecycle) {
        var opening = false
        fun visible() = model.screen === screen && lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)
        // Use the outer browser, never the transcript's loopback handler.
        val open: (String) -> Unit = { page ->
            if (!opening && visible()) {
                opening = true
                scope.launch {
                    try {
                        val rule = hub.perform {
                            it.startPortForward(screen.peer, PortForwardDirection.FORWARD, page, "")
                        }
                        if (!visible()) return@launch
                        val failure = hub.openForwardedPage(checkNotNull(rule.webUrl), browser, lifecycle)
                        if (failure != null && visible()) {
                            model.push(Screen.PortForwards(screen.peer, initialFailure = failure))
                        }
                    } catch (cancel: CancellationException) {
                        throw cancel
                    } catch (error: Exception) {
                        if (visible()) model.push(Screen.PortForwards(screen.peer, page, error.describe()))
                    } finally {
                        opening = false
                    }
                }
            }
        }
        open
    }
}

private fun RemoteServiceSnapshot.forwardTargets(): Map<String, String> {
    val names = members.associate { it.peerId to it.name }
    return contacts.filter {
        it.peerId in names && !it.paused && it.confirmation is ContactConfirmation.Confirmed
    }.associate { it.peerId to deviceLabel(it.peerId, it.name, contacts, names).text }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PortForwardScreen(hub: DeviceHub, screen: Screen.PortForwards, back: () -> Unit) {
    val snapshot by hub.state.collectAsState()
    val state = snapshot
    val scope = rememberCoroutineScope()
    val browser = LocalUriHandler.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var busy by remember { mutableStateOf<String?>(null) }
    val scroll = rememberScrollState()
    val keyboard = LocalSoftwareKeyboardController.current

    fun manage(key: String, operation: suspend () -> Unit) {
        if (busy != null) return
        screen.failure = null
        busy = key
        scope.launch {
            try {
                operation()
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (error: Exception) {
                screen.failure = error.describe()
            } finally {
                busy = null
            }
        }
    }
    fun open(url: String) {
        scope.launch { screen.failure = hub.openForwardedPage(url, browser, lifecycle) }
    }
    Scaffold(topBar = {
        TopAppBar(
            title = { Text(L10n.text("端口转发")) },
            navigationIcon = {
                IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回")) }
            },
        )
    }) { padding ->
        if (state == null) {
            Box(Modifier.padding(padding).fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            return@Scaffold
        }
        val targets = state.forwardTargets()
        val names = state.members.associate { it.peerId to it.name }
        Column(Modifier.padding(padding).consumeWindowInsets(padding).imePadding().fillMaxSize()) {
            screen.failure?.let { message ->
                Text(message, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp))
            }
            Column(
                Modifier.fillMaxSize().verticalScroll(scroll).padding(start = 16.dp, end = 16.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (!screen.retryingLink && state.portForwards.isNotEmpty()) {
                    SettingsGroup(L10n.text("正在转发")) {
                        state.portForwards.asReversed().forEachIndexed { index, rule ->
                            key(rule.id) {
                                if (index > 0) SettingsDivider(16)
                                ActivePort(rule, targets[rule.peerId] ?: names[rule.peerId] ?: rule.peerId.take(8),
                                    canStop = busy == null, open = ::open) {
                                    manage(rule.id) { hub.perform { it.stopPortForward(rule.id) } }
                                }
                            }
                        }
                    }
                    NotificationAccess(hub)
                }
                if (targets.isNotEmpty()) {
                    PortForwardForm(screen, targets, busy) { peer, direction, target, listen ->
                        keyboard?.hide()
                        manage("start") {
                            val rule = hub.perform { it.startPortForward(peer, direction, target, listen) }
                            screen.started()
                            scroll.scrollTo(0)
                            if (Uri.parse(target.trim()).isLoopbackWebPage()) {
                                rule.webUrl?.let(::open)
                            }
                        }
                    }
                } else {
                    Text(L10n.text("请先配对并启用另一台设备。"), Modifier.padding(16.dp))
                }
                if (!screen.retryingLink) {
                    SettingsGroup(L10n.text("本机")) {
                        val label = L10n.text("允许可信设备发起转发")
                        ListItem(
                            headlineContent = { Text(label) },
                            supportingContent = {
                                Text(if (state.controlIngress) L10n.text("开启后，可信设备可访问本机的 TCP 服务，也可在本机监听端口。")
                                     else L10n.text("请先在设备页允许其他设备控制本机。"))
                            },
                            trailingContent = {
                                Switch(checked = state.portForwardIngress, enabled = busy == null && (state.controlIngress || state.portForwardIngress),
                                    modifier = Modifier.semantics { contentDescription = label },
                                    onCheckedChange = { enabled ->
                                        manage("ingress") { hub.perform { it.setPortForwardIngress(enabled) } }
                                    })
                            },
                            colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
                        )
                    }
                }
                Text(L10n.text("仅限本机回环地址。任一端都可停止，断开连接后转发结束。"),
                    modifier = Modifier.padding(horizontal = 12.dp), style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

@Composable
private fun NotificationAccess(hub: DeviceHub) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
    val context = LocalContext.current
    val permission = Manifest.permission.POST_NOTIFICATIONS
    var granted by remember { mutableStateOf(context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED) }
    var denied by rememberSaveable { mutableStateOf(false) }
    fun refresh() {
        val allowed = context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
        if (!granted && allowed && hub.forwardingService.value) hub.startForwardingService()
        granted = allowed
    }
    val request = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        denied = !it
        refresh()
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { refresh() }
    if (!granted) {
        TextButton(onClick = {
            if (denied) {
                context.startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName))
            } else request.launch(permission)
        }) {
            Text(L10n.text("在通知栏管理转发"))
        }
    }
}

@Composable
private fun PortForwardForm(
    screen: Screen.PortForwards, targets: Map<String, String>, busy: String?,
    start: (String, PortForwardDirection, String, String) -> Unit,
) {
    LaunchedEffect(screen) { screen.suggestPeer(targets.keys) }
    val peer = screen.selectedPeer?.takeIf { it in targets }
    val direction = screen.direction
    val target = screen.target
    val enabled = busy == null
    val forward = direction == PortForwardDirection.FORWARD
    SettingsGroup(L10n.text("新建转发")) {
        SettingsChoice(L10n.text("设备"), targets.keys.toList(), peer.orEmpty(),
            { targets[it] ?: L10n.text("选择设备") }, enabled) { screen.selectedPeer = it }
        SettingsDivider(16)
        SettingsChoice(L10n.text("方向"), PortForwardDirection.entries, direction, {
            if (it == PortForwardDirection.FORWARD) L10n.text("正向（访问对方的服务）")
            else L10n.text("反向（共享本机服务）")
        }, enabled) { screen.direction = it }
        Column(Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedTextField(
                value = target, onValueChange = { screen.target = it }, modifier = Modifier.fillMaxWidth(),
                label = { Text(if (forward) L10n.text("对方的服务端口或本地链接") else L10n.text("本机服务端口")) },
                placeholder = { Text(if (forward) "http://localhost:3000" else "3000") },
                singleLine = !forward, maxLines = if (forward) 3 else 1, enabled = enabled,
                keyboardOptions = KeyboardOptions(
                    keyboardType = if (forward) KeyboardType.Uri else KeyboardType.Number,
                    imeAction = ImeAction.Next,
                ),
            )
            OutlinedTextField(
                value = screen.listen, onValueChange = { screen.listen = it }, modifier = Modifier.fillMaxWidth(),
                label = { Text(if (forward) L10n.text("本机监听端口") else L10n.text("对方的监听端口")) },
                placeholder = { Text(L10n.text("留空自动选择")) },
                singleLine = true, enabled = enabled, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
            )
            Button(onClick = {
                if (peer != null) start(peer, direction, target, screen.listen)
            }, enabled = enabled && peer != null && target.isNotBlank(), modifier = Modifier.align(Alignment.End)) {
                if (busy == "start") {
                    CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    Spacer(Modifier.width(8.dp))
                }
                Text(if (forward && Uri.parse(target.trim()).isLoopbackWebPage()) L10n.text("转发并打开")
                    else L10n.text("开始转发"))
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ActivePort(rule: PortForward, name: String, canStop: Boolean, open: (String) -> Unit, stop: () -> Unit) {
    val context = LocalContext.current
    val here = L10n.text("本机")
    val listener = if (rule.listeningHere) here else name
    val service = if (rule.listeningHere) name else here
    Column(Modifier.fillMaxWidth().padding(start = 16.dp, top = 14.dp, end = 12.dp, bottom = 6.dp)) {
        Text(L10n.text("{0} {1} → {2} {3}", listener, rule.listenPort, service, rule.targetPort),
            style = MaterialTheme.typography.titleSmall)
        if (rule.targetUnreachable) Text(L10n.text("未连上目标服务，请检查服务是否在运行。"),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            val url = rule.webUrl
            if (url != null) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("127.0.0.1:" + rule.listenPort, style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                    CopyIconButton(MaterialTheme.typography.bodyMedium, L10n.text("复制访问地址")) {
                        copyDiagnosticText(context, L10n.text("访问地址"), url)
                    }
                }
            } else {
                Text(L10n.text("在“{value}”上访问", name), Modifier.align(Alignment.CenterVertically),
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            Row {
                if (url != null) TextButton(onClick = { open(url) }) { Text(L10n.text("打开网页")) }
                TextButton(onClick = stop, enabled = canStop) { Text(L10n.text("停止"), color = MaterialTheme.colorScheme.error) }
            }
        }
    }
}
