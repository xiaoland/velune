package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.Inventory2
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import app.velune.bindings.application.DataTopic
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.launch
import app.velune.bindings.conversation.RuntimeResourceKind

@Composable
internal fun LibraryScreen(model: LibraryModel, hub: DeviceHub, refresh: () -> Unit, back: () -> Unit) {
    val devices by model.devices.collectAsState()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val peers = devices.keys
    LaunchedEffect(hub, peers) { hub.view(peers) }
    val connectedPeers = devices.values.filter { it.connected }.map { it.connection.peer }.toSet()
    LaunchedEffect(model, hub, lifecycle, connectedPeers) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            model.refresh()
            // The host publishes after any library write, so another device's edit shows here in place.
            for (connected in connectedPeers) {
                launch { hub.requests.dataChanges(connected, DataTopic.RESOURCE_LIBRARY).collect { model.requestRefresh(connected) } }
            }
        }
    }
    LibraryContent(model, devices, refresh, back)
}

@Composable
internal fun LibraryContent(model: LibraryModel, devices: Map<String, LibraryDevice>, refresh: () -> Unit, back: () -> Unit) {
    val groups = libraryGroups(devices.values)
    var route by rememberSaveable(stateSaver = LibraryRoute.Saver) { mutableStateOf(LibraryRoute()) }
    val peer = route.peer ?: groups.singleOrNull()?.connection?.peer
    val device = peer?.let(devices::get)
    var confirmDiscard by remember { mutableStateOf(false) }

    fun leaveEditor() {
        val selection = route.selection
        if (peer != null && selection != null) model.forget(peer, selection)
        route = route.parent() ?: route
    }
    val goBack: () -> Unit = {
        val selection = route.selection
        when {
            peer != null && device?.drift != null -> model.closeDrift(peer)
            selection != null && device?.dirty(selection) == true -> confirmDiscard = true
            selection != null -> leaveEditor()
            else -> route.parent()?.let { route = it } ?: back()
        }
    }
    BackHandler(enabled = route.parent() != null || device?.drift != null, onBack = goBack)
    if (confirmDiscard) LibraryDiscardDialog(
        cancel = { confirmDiscard = false },
        discard = { confirmDiscard = false; leaveEditor() },
    )
    val actions = LibraryPageActions(
        back = goBack,
        refresh = refresh,
        navigate = { route = it },
        replaceSelection = { from, to -> if (route.selection == from) route = route.copy(selection = to) },
    )
    when {
        peer == null || device == null -> LibraryDevicesPage(groups, actions) { route = route.copy(peer = it) }
        device.drift != null -> LibraryDriftPage(model, device, actions)
        route.rule != null -> LibraryRuleEditorPage(model, device, checkNotNull(route.rule), actions)
        route.rules -> LibraryRulesPage(model, device, route, actions)
        route.importFor != null -> LibraryImportPage(model, device, checkNotNull(route.importFor), actions)
        route.selection != null -> LibraryEditorPage(model, device, checkNotNull(route.selection), actions)
        route.kind != null -> LibraryKindPage(model, device, checkNotNull(route.kind), route, actions)
        else -> LibraryCategoriesPage(model, device, route, actions, showDevice = groups.size > 1)
    }
}

@Composable
internal fun LibraryDiscardDialog(cancel: () -> Unit, discard: () -> Unit) {
    AlertDialog(
        onDismissRequest = cancel,
        title = { Text(L10n.text("放弃未保存的修改？")) },
        confirmButton = { TextButton(onClick = discard) { Text(L10n.text("放弃修改")) } },
        dismissButton = { TextButton(onClick = cancel) { Text(L10n.text("取消")) } },
    )
}

internal class LibraryPageActions(
    val back: () -> Unit,
    val refresh: () -> Unit,
    val navigate: (LibraryRoute) -> Unit,
    /** Applies only while the user is still on [from], so a late save result never pulls them elsewhere. */
    val replaceSelection: (from: LibrarySelection, to: LibrarySelection?) -> Unit,
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryScaffold(
    title: String,
    actions: LibraryPageActions,
    busy: Boolean,
    refreshEnabled: Boolean? = null,
    refreshing: Boolean = false,
    back: () -> Unit = actions.back,
    extraActions: @Composable () -> Unit = {},
    bottomBar: (@Composable () -> Unit)? = null,
    content: @Composable (Modifier) -> Unit,
) {
    val snackbars = LocalAppSnackbars.current
    Scaffold(
        modifier = Modifier.imePadding(),
        topBar = {
            Column {
                TopAppBar(
                    title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = {
                        IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) }
                    },
                    actions = {
                        extraActions()
                        if (refreshEnabled != null) IconButton(onClick = actions.refresh, enabled = refreshEnabled && !refreshing) {
                            if (refreshing) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                            else Icon(Icons.Filled.Refresh, contentDescription = L10n.text("刷新资源库"))
                        }
                    },
                )
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth()) else Box(Modifier.size(width = 1.dp, height = 4.dp))
            }
        },
        bottomBar = {
            if (bottomBar != null) Box(Modifier.fillMaxWidth().navigationBarsPadding()) { bottomBar() }
        },
        snackbarHost = snackbars.host,
    ) { padding -> content(Modifier.fillMaxSize().padding(padding)) }
}

// The catalog and the detail can both be loading or report errors in the same LazyColumn.
private enum class CatalogRow { Notice, Offline, Failure, Loading }

/** Banner for the last action's outcome, then the connection state; both leave the previous content in place. */
internal fun LazyListScope.libraryStatus(model: LibraryModel, device: LibraryDevice) {
    val peer = device.connection.peer
    device.notice?.let { notice ->
        item(key = CatalogRow.Notice) {
            ListItem(
                headlineContent = { Text(notice, color = MaterialTheme.colorScheme.error) },
                trailingContent = {
                    IconButton(onClick = { model.dismissNotice(peer) }) {
                        Icon(Icons.Filled.Close, contentDescription = L10n.text("关闭提示"))
                    }
                },
            )
        }
    }
    when {
        !device.connected -> item(key = CatalogRow.Offline) {
            ListItem(headlineContent = {
                Text(if (device.catalog == null) L10n.text("设备离线，连接后可查看资源库") else L10n.text("设备离线，显示上次读取的内容"))
            })
        }
        device.failure != null -> item(key = CatalogRow.Failure) {
            ListItem(
                headlineContent = { Text(checkNotNull(device.failure), color = MaterialTheme.colorScheme.error) },
                trailingContent = { TextButton(onClick = { model.requestRefresh(peer, manual = true) }) { Text(L10n.text("重试")) } },
            )
        }
        !device.listedNow -> item(key = CatalogRow.Loading) {
            ListItem(
                headlineContent = { Text(L10n.text("正在读取资源库…")) },
                leadingContent = { CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp) },
            )
        }
    }
}

@Composable
internal fun LibraryDevicesPage(groups: List<LibraryDevice>, actions: LibraryPageActions, open: (String) -> Unit) {
    LibraryScaffold(L10n.text("资源库"), actions, busy = groups.any { it.loading },
        refreshEnabled = groups.any { it.connected && !it.refreshing }, refreshing = groups.any { it.refreshing }) { modifier ->
        if (groups.isEmpty()) {
            Box(modifier, contentAlignment = Alignment.Center) { EmptyState(Icons.Outlined.Inventory2, L10n.text("没有可用的执行设备")) }
        } else {
            LazyColumn(modifier) {
                item { SectionHeader(L10n.text("选择设备")) }
                items(groups, key = { it.connection.peer }) { device ->
                    ListItem(
                        modifier = Modifier.clickable(role = Role.Button) { open(device.connection.peer) },
                        headlineContent = { Text(device.connection.name) },
                        supportingContent = {
                            Text(when {
                                !device.connected -> L10n.text("设备离线")
                                device.failure != null -> device.failure
                                device.catalog != null -> resourceCount(device.catalog.resources.size)
                                else -> L10n.text("正在读取资源库…")
                            })
                        },
                        trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) },
                    )
                }
            }
        }
    }
}

@Composable
internal fun LibraryCategoriesPage(
    model: LibraryModel,
    device: LibraryDevice,
    route: LibraryRoute,
    actions: LibraryPageActions,
    showDevice: Boolean,
) {
    val catalog = device.catalog
    LibraryScaffold(
        L10n.text("资源库"), actions, busy = device.loading || device.busy,
        refreshEnabled = device.connected && !device.refreshing, refreshing = device.refreshing,
    ) { modifier ->
        LazyColumn(modifier) {
            if (showDevice) item(key = "device") { SectionHeader(device.connection.name) }
            libraryStatus(model, device)
            if (catalog != null) {
                items(libraryKinds, key = { "kind/${it.name}" }) { kind ->
                    val attention = catalog.attentionCount(kind)
                    val count = catalog.resources(kind).size
                    ListItem(
                        modifier = Modifier.clickable(role = Role.Button) { actions.navigate(route.copy(peer = device.connection.peer, kind = kind)) },
                        headlineContent = { Text(kind.title()) },
                        supportingContent = { Text(if (count == 1) L10n.text("1 项") else L10n.text("{value} 项", count)) },
                        trailingContent = {
                            CategoryTrailing(attention, device.unsaved.any { (it as? LibrarySelection.New)?.kind == kind })
                        },
                    )
                }
                item(key = "rules") {
                    ListItem(
                        modifier = Modifier.clickable(role = Role.Button) { actions.navigate(route.copy(peer = device.connection.peer, rules = true)) },
                        headlineContent = { Text(L10n.text("装配规则")) },
                        supportingContent = { Text(L10n.text("按条件决定会话加载哪些资源")) },
                        trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) },
                    )
                }
                val importable = catalog.runtimes
                if (importable.isNotEmpty()) {
                    item(key = "import") { SectionHeader(L10n.text("从代理导入")) }
                    for (runtime in importable) {
                        item(key = "import/${runtime.runtimeId}") {
                            ListItem(
                                modifier = Modifier.clickable(role = Role.Button) {
                                    actions.navigate(route.copy(peer = device.connection.peer, importFor = runtime.runtimeId))
                                },
                                headlineContent = { Text(runtime.name) },
                                supportingContent = {
                                    val count = catalog.entries(runtime.runtimeId).size
                                    if (count > 0) Text(L10n.text("{value} 项可导入", count))
                                },
                                trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) },
                            )
                        }
                        catalog.sources(runtime.runtimeId).filter { it.failure != null }.forEach { source ->
                            item(key = "source-failure/${source.runtimeId}/${source.kind.name}") {
                                ListItem(
                                    headlineContent = { Text(L10n.text("{0}：{1}", catalog.runtimeName(source.runtimeId), source.kind.title())) },
                                    supportingContent = { Text(checkNotNull(source.caption()), color = MaterialTheme.colorScheme.error) },
                                    trailingContent = { TextButton(onClick = { model.requestRefresh(device.connection.peer, manual = true) }, enabled = device.connected && !device.loading) { Text(L10n.text("重试")) } },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun CategoryTrailing(attention: Int, unsaved: Boolean) {
    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
        if (unsaved) UnsavedPill()
        if (attention > 0) BadgePill(LibraryBadge.ATTENTION)
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null)
    }
}

@Composable
internal fun BadgePill(badge: LibraryBadge) {
    val text = badge.title() ?: return
    val colors = MaterialTheme.colorScheme
    when (badge) {
        LibraryBadge.ATTENTION -> Pill(text, colors.errorContainer, colors.onErrorContainer)
        LibraryBadge.PENDING -> Pill(text, colors.tertiaryContainer, colors.onTertiaryContainer)
        else -> Pill(text, colors.secondaryContainer, colors.onSecondaryContainer)
    }
}

@Composable
internal fun UnsavedPill() = Pill(L10n.text("未保存"), MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
internal fun LibraryKindPage(model: LibraryModel, device: LibraryDevice, kind: RuntimeResourceKind, route: LibraryRoute, actions: LibraryPageActions) {
    val catalog = device.catalog
    val peer = device.connection.peer
    val drafts = device.edits.filterKeys { it is LibrarySelection.New && it.kind == kind }.keys.toList()
    LibraryScaffold(
        kind.title(), actions, busy = device.loading || device.busy,
        refreshEnabled = device.connected && !device.refreshing, refreshing = device.refreshing,
        extraActions = {
            IconButton(onClick = { actions.navigate(route.copy(selection = LibrarySelection.New(kind))) }) {
                Icon(Icons.Filled.Add, contentDescription = kind.editorTitle(creating = true))
            }
        },
    ) { modifier ->
        LazyColumn(modifier) {
            libraryStatus(model, device)
            items(drafts, key = { "draft/${(it as LibrarySelection.New).kind.name}" }) { selection ->
                ListItem(
                    modifier = Modifier.clickable(role = Role.Button) { actions.navigate(route.copy(peer = peer, selection = selection)) },
                    headlineContent = { Text(device.edits[selection]?.draft?.name?.ifBlank { null } ?: L10n.text("未命名")) },
                    trailingContent = { UnsavedPill() },
                )
            }
            if (catalog != null) {
                val resources = catalog.resources(kind)
                items(resources, key = { "resource/${it.id}" }) { summary ->
                    val selection = LibrarySelection.Existing(summary.id)
                    ListItem(
                        modifier = Modifier.clickable(role = Role.Button) { actions.navigate(route.copy(peer = peer, selection = selection)) },
                        headlineContent = { Text(summary.name) },
                        supportingContent = {
                            val count = catalog.enabledCount(summary.id)
                            Text(if (count == 0) L10n.text("未启用") else L10n.text("已启用于 {value} 个代理", count))
                        },
                        trailingContent = {
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                if (device.dirty(selection)) UnsavedPill()
                                BadgePill(catalog.badge(summary.id))
                            }
                        },
                    )
                }
                if (resources.isEmpty() && drafts.isEmpty() && device.listedNow) {
                    item(key = "empty") { ListItem(headlineContent = { Text(L10n.text("此分类还没有资源")) }) }
                }
            }
        }
    }
}
