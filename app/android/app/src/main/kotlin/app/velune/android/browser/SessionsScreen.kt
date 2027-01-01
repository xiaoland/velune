package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.collection.LruCache
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.CloudOff
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.SearchOff
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationSearch
import app.velune.bindings.application.LoadedConversationSearch
import app.velune.bindings.application.SearchCoverage
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch

internal enum class SessionSearchEmptyVisual { PROGRESS, NO_MATCHES }

internal fun sessionSearchEmptyVisual(
    sectionsEmpty: Boolean,
    searching: Boolean,
    query: String,
    notices: Boolean,
): SessionSearchEmptyVisual? {
    if (!sectionsEmpty || notices) return null
    return when {
        searching -> SessionSearchEmptyVisual.PROGRESS
        query.isNotBlank() -> SessionSearchEmptyVisual.NO_MATCHES
        else -> null
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SessionsContent(
    devices: List<DeviceSummary>?,
    listings: List<Pair<DeviceSummary, DeviceListing>>,
    filter: String? = null,
    failure: String?,
    refreshing: Boolean,
    actions: SessionsActions,
    search: (suspend (String, String, ConversationBrowserPreferences) -> ConversationSearch)? = null,
    searches: LruCache<SessionSearchKey, ConversationSearch>? = null,
    preferences: SessionBrowserPreferences = SessionBrowserPreferences(device = filter),
    archived: Boolean = false,
) {
    var searching by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    var focusSearch by remember { mutableStateOf(false) }
    var details by remember { mutableStateOf<String?>(null) }
    details?.let { FailureDetailsDialog(it) { details = null } }
    val closeSearch: () -> Unit = {
        searching = false
        query = ""
        searches?.evictAll()
    }
    BackHandler(enabled = searching, onBack = closeSearch)
    val listingsByPeer = listings.associate { it.first.peerId to it.second }
    var searchRetries by remember(query) { mutableStateOf(emptyMap<String, Int>()) }
    fun retrySearch(peer: String) { searchRetries = searchRetries + (peer to ((searchRetries[peer] ?: 0) + 1)) }
    val shown = listings.filter { archived || preferences.show(it.first.peerId) }
    val needle = query.trim()
    val browsing = rememberLazyListState()
    val list = if (needle.isEmpty()) browsing else key(needle) { rememberLazyListState() }
    val expandedFab by remember { derivedStateOf { browsing.firstVisibleItemIndex == 0 } }
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateFlow.collectAsState()
    val visible = lifecycle.isAtLeast(Lifecycle.State.STARTED)
    val ready = listings.filter { (_, listing) ->
        (listing.browserPreferences != null || search == null) && listing.canShowRows(needle)
    }
    val updating = shown.any { (device, listing) ->
        listing.failure == null &&
            listing.browserPreferences?.matchesIgnoringFolds(preferences.core(device.peerId, archived)) == false
    }
    val matchingDevices = if (needle.isEmpty()) emptySet() else ready
        .filter { (device, _) -> device.searchName.contains(needle, ignoreCase = true) }.mapTo(mutableSetOf()) { it.first.peerId }
    val results = if (search == null || needle.isEmpty()) emptyMap() else ready
        .filter { it.first.peerId !in matchingDevices }.associate { (device, listing) ->
            val intent = preferences.core(device.peerId, archived)
            val request = SessionSearchKey(device.peerId, needle, intent)
            val result by key(request) {
                val cached = remember { searches?.get(request)?.let { DeviceSearch(it, intent) } }
                produceState(cached, listing.directoryRevision, listing.failure, listing.directoryDisconnected,
                    device.status.tone, visible, searchRetries[device.peerId]) {
                    if (!visible || listing.directoryRevision == 0L || listing.failure != null ||
                        listing.directoryDisconnected || device.status.tone != Tone.Positive) return@produceState
                    delay(150)
                    try {
                        val matches = search(device.peerId, needle, intent)
                        currentCoroutineContext().ensureActive()
                        // A prior empty result cannot establish that a new search is complete.
                        if (matches.conversations.isEmpty()) searches?.remove(request) else searches?.put(request, matches)
                        value = DeviceSearch(matches, intent)
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        val disconnected = error.isInterruptedRead()
                        value = DeviceSearch(value?.matches, value?.intent, error.describe().takeUnless { disconnected }, disconnected)
                    }
                }
            }
            device.peerId to result
        }
    val foldState = (preferences.collapsed to preferences.expandedRead).takeIf { !archived && needle.isEmpty() }
    val applicable = ready.filter { (device, _) ->
        needle.isEmpty() || search == null || device.peerId in matchingDevices || results[device.peerId]?.matches != null
    }
    val projected = applicable.map { (device, listing) ->
        key(device.peerId) {
            val intent = preferences.core(device.peerId, archived)
            val response = results[device.peerId]
            val result = response?.matches
            val mode = when {
                needle.isEmpty() -> LoadedConversationSearch.None
                device.peerId in matchingDevices || result != null -> LoadedConversationSearch.Matched
                else -> LoadedConversationSearch.Query(needle)
            }
            val source = remember(result?.conversations, listing.conversations) {
                result?.conversations?.filter { it.group != null } ?: listing.conversations
            }
            val input = remember(source, listing.active, listing.runtimes, listing.harnesses,
                listing.projects, listing.projectNames, listing.conversationProjects) {
                listing.loadedListInput(source)
            }
            val pages = when {
                result != null && response?.intent?.matchesIgnoringFolds(intent) == true -> result.groups
                mode == LoadedConversationSearch.None &&
                    listing.browserPreferences?.matchesIgnoringFolds(intent) == true -> listing.groups
                else -> emptyList()
            }
            val inScope = archived || preferences.show(device.peerId)
            device to remember(input, listing, intent, mode, pages, archived, inScope) {
                input.project(listing, intent, archived, mode, pages, inScope)
            }
        }
    }
    val manualOrder = !archived && needle.isEmpty()
    val sections = remember(projected, foldState, archived, manualOrder, L10n.language) {
        sessionSections(projected, foldState?.let { preferences::isFolded }, manualOrder = manualOrder)
    }
    ReportLoadFrame("sessions_rows", sections.isNotEmpty())
    val rowsBySection = remember(sections, preferences.forkFolded, needle.isNotEmpty()) {
        sections.map { it to forkTree(it.rows, preferences.forkFolded, searchActive = needle.isNotEmpty()) }
    }
    val deviceNotices = shown.mapNotNull { (device, listing) ->
        val searchResult = results[device.peerId]
        val partial = searchResult?.matches?.coverage as? SearchCoverage.Partial
        val failure = (if (needle.isEmpty()) listing.failure else searchResult?.failure)
            ?.let { DeviceStatus(it, Tone.Negative) }
            ?: partial?.let {
                DeviceStatus(L10n.text("搜索结果不完整"), Tone.Negative,
                    it.failures.firstOrNull()?.failure?.message?.let(L10n::diagnostic))
            }
            ?: listing.listIssue().takeIf { needle.isEmpty() }
        val recovering = failure == null && device.status.tone != Tone.Negative &&
            (listing.directoryDisconnected || searchResult?.disconnected == true || device.status.tone != Tone.Positive)
        val notice = recoveryNotice(device.peerId, recovering)
        val status = when {
            device.status.tone == Tone.Negative -> device.status
            failure != null -> failure
            else -> notice
        }
        status?.let { device to it }
    }
    // 连接恢复和显示缓存可能只相差一帧。把无操作的短暂状态放在已有标题栏里，
    // 避免用户认准会话后，首行因插入或移除提示而移动。错误和重试仍逐台展示。
    val (reconnecting, unreachable) = deviceNotices.partition { it.second.tone == Tone.Neutral }
    val showRecoveryInTitle = !searching && sections.isNotEmpty() && reconnecting.isNotEmpty()
    val pending = shown.filter { (device, listing) ->
        listing.failure == null && (listing.directoryRevision == 0L || ready.none { it.first.peerId == device.peerId })
    }
    val waitingForFirstList = sections.isEmpty() && needle.isEmpty() && pending.isNotEmpty()
    val waitingForStartup = failure == null && (devices == null || waitingForFirstList)
    ReportLoadFrame("sessions_startup_status", waitingForStartup)
    val searchingDirectory = needle.isNotEmpty() && (pending.isNotEmpty() || ready.any { (device, listing) ->
        listing.failure == null && !listing.directoryDisconnected && device.status.tone == Tone.Positive &&
            device.peerId in results && results[device.peerId].let {
                val intent = preferences.core(device.peerId, archived)
                it == null || it.failure == null && !it.disconnected && it.intent?.matchesIgnoringFolds(intent) != true
            }
    })
    val emptySearchVisual = sessionSearchEmptyVisual(sections.isEmpty(), searchingDirectory, query, deviceNotices.isNotEmpty())
    val canStart = !archived && listings.any { it.canStartConversation() }
    val filtered = !archived && preferences.hasFilters
    ReportLoadFrame("sessions_new_ready", canStart && !searching)
    val multipleDevices = (devices?.size ?: 0) > 1
    val projectScoped = !archived && (preferences.project != null || preferences.withoutProject)
    val showDevice = multipleDevices && (archived || preferences.device == null && preferences.project == null)
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var display by rememberSaveable { mutableStateOf(false) }
    var management by remember { mutableStateOf<SessionRow?>(null) }
    var pendingCommand by remember { mutableStateOf<Pair<SessionRow, SessionCommandDialog>?>(null) }
    val context = androidx.compose.ui.platform.LocalContext.current
    var loadingGroups by remember { mutableStateOf(emptySet<String>()) }
    var rowWrites by remember { mutableStateOf(emptyMap<String, SessionWriteFeedback>()) }
    var markingReadGroups by remember { mutableStateOf(emptySet<String>()) }
    var markReadFailures by remember { mutableStateOf(emptyMap<String, String>()) }
    var retryingDevices by remember { mutableStateOf(emptySet<String>()) }
    var scrollWhenUpdated by remember { mutableStateOf(false) }
    LaunchedEffect(updating, preferences) {
        if (!updating && scrollWhenUpdated) {
            scrollWhenUpdated = false
            browsing.requestScrollToItem(0)
        }
    }
    val changePreferences: (SessionBrowserPreferences) -> Unit = { next ->
        if (!next.sameExceptFolds(preferences)) {
            browsing.requestScrollToItem(0)
            scrollWhenUpdated = true
        }
        actions.preferences?.invoke(next) ?: actions.filter(next.device)
    }
    val clearFilters: (@Composable () -> Unit)? = if (!filtered) null else ({
        TextButton(onClick = { changePreferences(preferences.clearFilters()) }) { Text(L10n.text("清除筛选")) }
    })
    val manage = actions.manage
    val order = rememberSessionOrder(
        list, rowsBySection, manualOrder && manage != null, actions.reorder, snackbar,
        busy = { rowWrites[it]?.running == true }, menu = { management = it },
    )
    fun retryDevice(peer: String) {
        val read = actions.refreshDevice ?: return
        if (peer in retryingDevices) return
        retryingDevices = retryingDevices + peer
        scope.launch {
            try {
                read(peer)
            } finally {
                retryingDevices = retryingDevices - peer
            }
        }
    }
    fun manageRow(row: SessionRow, action: SessionManagementAction, value: String? = null) {
        if (manage == null) return
        val begun = rowWrites.beginSessionWrite(row.key, action, value) ?: return
        rowWrites = begun
        scope.launch {
            try {
                manage(row, action, value)
                rowWrites = rowWrites.finishSessionWrite(row.key)
                action.undo?.let { undo ->
                    val result = snackbar.showSnackbar(L10n.text("已归档"), L10n.text("撤销"), withDismissAction = true, duration = SnackbarDuration.Long)
                    if (result == SnackbarResult.ActionPerformed) manageRow(row, undo, null)
                }
            } catch (error: CancellationException) {
                rowWrites = rowWrites.finishSessionWrite(row.key)
                throw error
            } catch (error: Exception) {
                val detail = error.describe()
                rowWrites = rowWrites.failSessionWrite(row.key, detail)
                val title = if (action == SessionManagementAction.Stop) L10n.text("无法停止会话") else L10n.text("无法完成操作")
                snackbar.showSnackbar(L10n.text("{0}：{1}", title, detail), withDismissAction = true)
            }
        }
    }
    val chooseAction: (SessionRow, SessionManagementAction) -> Unit = { row, action ->
        management = null
        val copy = row.copyValue(action)
        val dialog = SessionCommandDialog.entries.firstOrNull { it.command == action }
        when {
            copy != null -> copyDiagnosticText(context, action.label, copy)
            dialog != null -> pendingCommand = row to dialog
            else -> manageRow(row, action)
        }
    }
    if (display) SessionDisplaySheet(preferences, changePreferences) { display = false }
    management?.let { row ->
        SessionManagementSheet(row, actions, close = { management = null },
            restore = order.moves[row.key]?.restore()) { chooseAction(row, it) }
    }
    pendingCommand?.let { (row, dialog) ->
        SessionCommandConfirmation(row, dialog, close = { pendingCommand = null }, submit = { value ->
            pendingCommand = null
            manageRow(row, dialog.command, value)
        }) { title -> checkNotNull(manage)(row, dialog.command, title) }
    }
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            Column {
                if (searching) SearchBar(query, { query = it }, focusSearch, close = closeSearch)
                else TopAppBar(
                    title = {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(if (archived) L10n.text("已归档") else L10n.text("会话"))
                            if (showRecoveryInTitle) {
                                val devicesText = reconnecting.joinToString { it.first.name }
                                Text(
                                    L10n.text("{0}：{1}", reconnecting.first().second.text, devicesText),
                                    modifier = Modifier.padding(start = 12.dp),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    style = MaterialTheme.typography.bodySmall,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    },
                    navigationIcon = {
                        actions.back?.let { back ->
                            IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) }
                        }
                    },
                    actions = {
                        if (!devices.isNullOrEmpty()) {
                            IconButton(onClick = { focusSearch = true; searching = true }) { Icon(Icons.Filled.Search, contentDescription = L10n.text("搜索会话")) }
                        }
                        if (!archived) OverflowMenu(
                            devicesReady = devices != null, actions = actions,
                            listOptions = if (!devices.isNullOrEmpty() && actions.preferences != null) ({ display = true }) else null,
                        )
                    },
                )
                if (!devices.isNullOrEmpty() && !archived && (!searching || filtered)) {
                    SessionBrowserFilters(
                        devices, listings, preferences, changePreferences,
                        deviceOnly = actions.preferences == null, selectedOnly = searching,
                    )
                }
            }
        },
        floatingActionButton = {
            if (canStart && !searching) ExtendedFloatingActionButton(
                onClick = actions.newSession, expanded = expandedFab,
                icon = { Icon(Icons.Filled.Add, contentDescription = null) }, text = { Text(L10n.text("新会话")) },
                modifier = Modifier.semantics { contentDescription = L10n.text("新会话") },
            )
        },
    ) { padding ->
        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = { if (!refreshing) actions.refresh() },
            modifier = Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding(),
        ) {
            when {
                failure != null -> EmptyState(Icons.Outlined.ErrorOutline, L10n.text("远程控制没有启动"), failure)
                devices == null -> EmptyState(
                    Icons.Outlined.Devices, L10n.text("正在读取已配对的设备"), "",
                ) { TextButton(onClick = actions.problems) { Text(L10n.text("查看问题")) } }
                devices.isEmpty() -> EmptyState(Icons.Outlined.Devices, L10n.text("连接执行设备"), L10n.text("选择支持运行代理的设备，扫描它的二维码或打开邀请链接。")) {
                    Button(onClick = actions.add) { Text(L10n.text("添加设备")) }
                }
                sections.isEmpty() && unreachable.isNotEmpty() && unreachable.size == shown.size &&
                    results.values.none { it?.matches?.coverage is SearchCoverage.Partial } -> {
                    val title = if (needle.isEmpty()) L10n.text("无法读取会话") else L10n.text("无法完成搜索")
                    val problems = unreachable.joinToString("\n") { (device, problem) -> L10n.text("{0}：{1}", device.name, problem.text) }
                    EmptyState(Icons.Outlined.CloudOff, title, problems) {
                        if (waitingForFirstList && unreachable.all { it.second.tone == Tone.Attention }) {
                            TextButton(onClick = actions.devices) { Text(L10n.text("查看设备")) }
                        } else {
                            Button(onClick = {
                                when {
                                    needle.isNotEmpty() -> unreachable.forEach { retrySearch(it.first.peerId) }
                                    unreachable.size == 1 && actions.refreshDevice != null -> retryDevice(unreachable.single().first.peerId)
                                    else -> actions.refresh()
                                }
                            }, enabled = !refreshing) { Text(L10n.text("重试")) }
                            if (unreachable.any { it.second.detail != null }) {
                                TextButton(onClick = {
                                    details = unreachable.joinToString("\n\n") { (device, issue) -> "${device.name}\n${issue.detail ?: issue.text}" }
                                }) { Text(L10n.text("错误详情")) }
                            } else TextButton(onClick = actions.problems) { Text(L10n.text("查看问题")) }
                        }
                    }
                }
                waitingForFirstList -> {
                    val notices = deviceNotices.associate { (device, status) -> device.peerId to status.text }
                    val progress = pending.joinToString("\n") { (device, listing) ->
                        val status = notices[device.peerId] ?: listing.failure ?:
                            if (device.status.tone == Tone.Positive) L10n.text("正在读取会话") else L10n.text("正在连接")
                        L10n.text("{0}：{1}", device.name, status)
                    }
                    EmptyState(Icons.Outlined.Devices, L10n.text("正在加载会话"), progress) {
                        TextButton(onClick = actions.devices) { Text(L10n.text("查看设备")) }
                    }
                }
                emptySearchVisual == SessionSearchEmptyVisual.PROGRESS -> EmptyState(
                    visual = { CircularProgressIndicator(Modifier.size(40.dp)) },
                    title = L10n.text("正在搜索会话"),
                )
                emptySearchVisual == SessionSearchEmptyVisual.NO_MATCHES ->
                    EmptyState(Icons.Outlined.SearchOff, L10n.text("没有匹配“{value}”的会话", needle), action = clearFilters)
                sections.isEmpty() && deviceNotices.isEmpty() -> EmptyState(Icons.Outlined.ChatBubbleOutline,
                    when {
                        archived -> L10n.text("没有已归档的会话")
                        filtered -> L10n.text("筛选范围内没有会话")
                        else -> L10n.text("还没有会话")
                    },
                    action = clearFilters,
                )
                else -> LazyColumn(state = list, modifier = Modifier.fillMaxSize().sessionOrderGestures(order), contentPadding = PaddingValues(bottom = 96.dp)) {
                    items(if (showRecoveryInTitle) unreachable else deviceNotices, key = { "status/" + it.first.peerId }) { (device, status) ->
                        val retry = if (needle.isEmpty()) {
                            actions.refreshDevice?.let { { retryDevice(device.peerId) } } ?: actions.refresh
                        } else ({ retrySearch(device.peerId) })
                        DeviceNotice(device.name, status, onRetry = retry, refreshing = refreshing,
                            retrying = device.peerId in retryingDevices) {
                            if (status.detail != null) details = "${device.name}\n${status.detail}" else actions.problems()
                        }
                    }
                    if (sections.isEmpty() && (needle.isNotEmpty() || filtered)) {
                        item(key = "empty-results") {
                            Column(
                                Modifier.fillMaxWidth().padding(16.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                if (searchingDirectory) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                                Text(
                                    if (searchingDirectory) L10n.text("正在搜索会话") else L10n.text("已返回的结果中没有匹配的会话"),
                                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                if (!searchingDirectory) clearFilters?.invoke()
                            }
                        }
                    }
                    val firstGroup = sections.firstOrNull { it.foldable }?.key
                    rowsBySection.forEach { (section, nodes) ->
                        if (section.foldable) item(key = "h/" + section.key) {
                            Column {
                                if (section.key != firstGroup) {
                                    HorizontalDivider(thickness = 1.dp, color = MaterialTheme.colorScheme.outlineVariant)
                                    Spacer(Modifier.size(8.dp))
                                }
                                val id = section.pages.single().id
                                val create = actions.newSessionIn?.takeIf {
                                    !archived && id.group !is ConversationGroupKey.Status && actions.canStartIn(id)
                                }
                                val markRead = actions.markRead?.takeIf {
                                    id.group == reviewGroup && !section.collapsed && section.rows.isNotEmpty()
                                }
                                SessionGroupHeader(
                                    section, showDevice = showDevice,
                                    canFold = needle.isEmpty() || id.peer in matchingDevices,
                                    create = create?.let { { it(id) } },
                                    markAllRead = markRead?.let { mark ->
                                        {
                                            if (section.key !in markingReadGroups) {
                                                markingReadGroups = markingReadGroups + section.key
                                                markReadFailures = markReadFailures - section.key
                                                scope.launch {
                                                    try {
                                                        mark(section.rows)
                                                    } catch (error: CancellationException) {
                                                        throw error
                                                    } catch (error: Exception) {
                                                        val detail = error.describe()
                                                        markReadFailures = markReadFailures + (section.key to detail)
                                                        snackbar.showSnackbar(L10n.text("无法全部标为已读：{value}", detail), withDismissAction = true)
                                                    } finally {
                                                        markingReadGroups = markingReadGroups - section.key
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    markAllReadRunning = section.key in markingReadGroups,
                                    markAllReadFailure = markReadFailures[section.key],
                                ) {
                                    changePreferences(preferences.toggle(id))
                                }
                            }
                        } else if (!archived) item(key = "h/" + section.key) { SectionHeader(section.title) }
                        items(nodes, key = { it.row.key }, contentType = { "session" }) { node ->
                            val row = node.row
                            val write = rowWrites[row.key]
                            SessionItem(
                                row, fork = node, pending = actions.pending(row),
                                modifier = Modifier.sessionInsertion(order, row.key),
                                move = order.moves[row.key].takeUnless { write?.running == true },
                                toggleFork = { changePreferences(preferences.toggleFork(row.key)) },
                                showDevice = showDevice && !section.foldable,
                                showProject = !projectScoped && !section.isProject,
                                write = write,
                                retryWrite = write?.takeIf { it.failure != null }?.let { feedback ->
                                    { manageRow(row, feedback.action, feedback.value) }
                                },
                                open = { actions.open(row.peer, row.target()) },
                                longPress = if (manage != null && write?.running != true) ({ management = row }) else null,
                                manage = { chooseAction(row, it) },
                            )
                        }
                        val more = section.pages.filter { page ->
                            page.remaining > 0 && (needle.isEmpty() || page.id.peer in matchingDevices)
                        }
                        val pageIssues = more.mapNotNull { page ->
                            listingsByPeer[page.id.peer]?.pageIssue(page.id.group)?.takeIf { needle.isEmpty() }?.let { page to it }
                        }
                        if (section.expanding && section.total > 0) item(key = "more/" + section.key) {
                            Text(
                                L10n.text("正在加载"), style = MaterialTheme.typography.labelLarge,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.heightIn(min = 40.dp).wrapContentHeight()
                                    .padding(start = SessionTitleInset, end = 16.dp),
                            )
                        } else if (!section.collapsed && more.isNotEmpty()) item(key = "more/" + section.key) {
                            Column(Modifier.padding(start = SessionTitleInset, end = 16.dp)) {
                                pageIssues.forEach { (page, detail) ->
                                    val device = shown.firstOrNull { it.first.peerId == page.id.peer }?.first
                                    Text(if (showDevice && device != null) L10n.text("{0}：{1}", device.name, detail) else detail,
                                        style = MaterialTheme.typography.bodySmall)
                                }
                                TextButton(
                                    enabled = section.key !in loadingGroups,
                                    onClick = {
                                        val targets = if (pageIssues.isEmpty()) more else pageIssues.map { it.first }
                                        loadingGroups = loadingGroups + section.key
                                        scope.launch {
                                            try {
                                                coroutineScope { targets.map { async { actions.loadMore(it.id) } }.awaitAll() }
                                            } finally {
                                                loadingGroups = loadingGroups - section.key
                                            }
                                        }
                                    },
                                    contentPadding = PaddingValues(0.dp),
                                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onSurfaceVariant),
                                ) {
                                    val title = when {
                                        section.key in loadingGroups -> L10n.text("正在加载")
                                        pageIssues.isNotEmpty() -> L10n.text("重试")
                                        else -> L10n.text("显示更多（还有 {value} 个）", more.sumOf { it.remaining })
                                    }
                                    Text(title, style = MaterialTheme.typography.labelLarge)
                                }
                            }
                        }
                    }
                }
            }
            SessionDragPreview(order, showDevice, projectScoped)
            if ((updating || searchingDirectory) && !refreshing && sections.isNotEmpty()) {
                LinearProgressIndicator(Modifier.fillMaxWidth().align(Alignment.TopCenter))
            }
        }
    }
}
