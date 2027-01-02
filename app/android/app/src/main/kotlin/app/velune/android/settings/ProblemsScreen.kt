package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DetachedRecoveryProblem
import app.velune.bindings.telemetry.ProblemRecord
import app.velune.bindings.telemetry.ProblemStatus
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import java.text.DateFormat
import java.util.Date

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ProblemsScreen(
    hub: DeviceHub,
    location: ProblemLocation?,
    workspace: (String) -> DeviceWorkspace,
    openConversation: (String, ConversationTarget.Existing) -> Unit,
    back: () -> Unit,
) {
    val store = hub.problems
    val deviceState by hub.state.collectAsState()
    val devices = deviceState?.conversationContacts().orEmpty().filter { location == null || it.peerId == location.peer }
    var recoveries by remember { mutableStateOf<Map<String, List<DetachedRecoveryProblem>>>(emptyMap()) }
    var recoveryFailures by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
    var confirmation by remember { mutableStateOf<Pair<String, DetachedRecoveryProblem>?>(null) }
    var discarding by remember { mutableStateOf(false) }
    var checking by remember { mutableStateOf(emptySet<String>()) }
    val snapshot by store.snapshot.collectAsState()
    val storageFailure by store.storageFailure.collectAsState()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var selectedId by rememberSaveable { mutableStateOf<String?>(null) }
    val records = snapshot?.records?.asReversed()?.filter { problem ->
        location == null || (problem.activity.peerId == location.peer &&
            (location.conversationId == null || problem.activity.conversationId == location.conversationId))
    }
    var readFailure by remember { mutableStateOf(false) }
    val refreshFeedback = rememberManualReadFeedback(Unit, loading = { checking.isNotEmpty() },
        failed = { readFailure || recoveryFailures.isNotEmpty() })
    var dismissFailure by remember { mutableStateOf(false) }
    var retry by remember { mutableStateOf(0) }
    LaunchedEffect(retry) {
        readFailure = !store.refresh() && store.storageFailure.value
    }
    LaunchedEffect(storageFailure) { if (!storageFailure) readFailure = false }
    val peers = devices.mapTo(mutableSetOf()) { it.peerId }
    LaunchedEffect(peers, retry, location) {
        checking = peers
        recoveries = recoveries.filterKeys { it in peers }
        recoveryFailures = emptyMap()
        for (device in devices) launch {
            try {
                val entries = hub.requests.read(device.peerId, NativeOperation.CONVERSATION_READ, activityKey = "detached-recovery-list") { it.listDetachedRecoveryProblems() }
                recoveries = recoveries + (device.peerId to entries.filter {
                    location?.conversationId == null || it.conversationId == location.conversationId
                })
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                recoveryFailures = recoveryFailures + (device.peerId to error.describe())
            } finally {
                checking = checking - device.peerId
            }
        }
    }
    confirmation?.let { (peer, entry) ->
        val deviceName = devices.firstOrNull { it.peerId == peer }?.let {
            deviceLabel(peer, it.name, deviceState?.contacts.orEmpty()).text
        } ?: return@let
        AlertDialog(
            onDismissRequest = { confirmation = null },
            title = { Text(L10n.text("放弃恢复？")) },
            text = { Text(L10n.text("设备：{0}\n会话：{1}\n代理：{2}\n\nVelune 将停止尝试恢复这一轮。已有会话、消息和草稿会保留。", deviceName, entry.conversationId, entry.runtimeId)) },
            dismissButton = { TextButton(onClick = { confirmation = null }) { Text(L10n.text("取消")) } },
            confirmButton = {
                TextButton(onClick = {
                    confirmation = null
                    discarding = true
                    scope.launch {
                        try {
                            hub.requests.call(peer, NativeOperation.CONVERSATION_WRITE) { it.discardDetachedRecovery(entry.recoveryId) }
                            recoveries = recoveries + (peer to recoveries[peer].orEmpty().filterNot { it.recoveryId == entry.recoveryId })
                            recoveryFailures = recoveryFailures - peer
                        } catch (error: CancellationException) {
                            throw error
                        } catch (error: Exception) {
                            recoveryFailures = recoveryFailures + (peer to error.describe())
                        } finally {
                            discarding = false
                        }
                    }
                }) { Text(L10n.text("放弃恢复")) }
            },
        )
    }
    val listState = rememberLazyListState()
    val selected = records?.firstOrNull { it.id == selectedId }
    val latest = records?.firstOrNull()
    val goBack = { if (selected != null) { selectedId = null; dismissFailure = false } else back() }
    BackHandler(enabled = selected != null, onBack = goBack)
    Scaffold(topBar = {
        TopAppBar(
            title = { Text(if (selected != null) L10n.text("问题详情") else if (location?.conversationId != null) L10n.text("会话问题") else L10n.text("问题记录")) },
            navigationIcon = { IconButton(onClick = goBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回")) } },
            actions = {
                if (selected == null && devices.isNotEmpty()) {
                    IconButton(onClick = {
                        refreshFeedback.begin()
                        retry++
                    }, enabled = !discarding && checking.isEmpty() && !refreshFeedback.running) {
                        when {
                            refreshFeedback.running -> CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                            refreshFeedback.completed -> Icon(Icons.Filled.Check, L10n.text("已刷新"))
                            else -> Icon(Icons.Filled.Refresh, L10n.text("刷新问题"))
                        }
                    }
                }
                if (selected != null || location != null) {
                    IconButton(onClick = {
                        copyDiagnosticText(context, L10n.text("Velune 诊断"), problemReport(location, selected ?: latest, androidDiagnosticClient()))
                    }) { Icon(Icons.Outlined.ContentCopy, L10n.text("复制诊断")) }
                }
            },
        )
    }) { insets ->
        LazyColumn(
            state = if (selected == null) listState else rememberLazyListState(),
            modifier = Modifier.fillMaxSize().padding(insets),
            contentPadding = PaddingValues(vertical = 8.dp),
        ) {
            if (readFailure || storageFailure || dismissFailure) item {
                Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                    Text(when {
                        readFailure -> L10n.text("暂时无法读取本机问题记录。")
                        dismissFailure -> L10n.text("暂时无法移除这条记录。")
                        else -> L10n.text("最近有问题记录未能保存。")
                    }, color = MaterialTheme.colorScheme.error)
                    if (readFailure) TextButton(onClick = { retry++ }) { Text(L10n.text("重试")) }
                }
            }
            if (selected == null) for (device in devices) {
                val deviceName = deviceLabel(device.peerId, device.name, deviceState?.contacts.orEmpty()).text
                val entries = recoveries[device.peerId].orEmpty()
                val failure = recoveryFailures[device.peerId]
                if (entries.isNotEmpty() || failure != null || device.peerId in checking) {
                    item {
                        Text(L10n.text("{value} 的轮次恢复", deviceName), Modifier.padding(16.dp), style = MaterialTheme.typography.titleMedium)
                    }
                }
                if (device.peerId in checking) item {
                    Text(L10n.text("正在检查轮次恢复…"), Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodyMedium)
                }
                if (failure != null) item {
                    Text(failure, Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.error)
                }
                items(entries, key = { "${device.peerId}:${it.recoveryId}" }) { entry ->
                    ListItem(
                        headlineContent = { Text(L10n.text("无法恢复远端轮次")) },
                        supportingContent = { SelectionContainer { Text(L10n.text("{0}\n会话：{1}\n代理：{2}", L10n.diagnostic(entry.detail), entry.conversationId, entry.runtimeId)) } },
                        trailingContent = {
                            TextButton(onClick = { confirmation = device.peerId to entry }, enabled = !discarding && device.peerId !in checking && failure == null) { Text(L10n.text("放弃恢复")) }
                        },
                    )
                    HorizontalDivider()
                }
            }
            if (selected != null) {
                item {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text(selected.headline(), style = MaterialTheme.typography.titleLarge)
                        selected.context()?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
                        Text(problemTime(selected), style = MaterialTheme.typography.bodySmall)
                        Text(L10n.text(selected.userFacing.explanation), style = MaterialTheme.typography.bodyLarge)
                        val peer = selected.activity.peerId
                        if (peer != null && peer in peers) {
                            ProblemRecoveryActions(selected, peer, hub, workspace(peer), openConversation)
                        }
                        if (L10n.text(selected.activity.operation) != selected.headline()) {
                            Text(L10n.text("来源 {value}", L10n.text(selected.activity.operation)), style = MaterialTheme.typography.bodySmall)
                        }
                        selected.failure.code.takeIf { it.isNotBlank() }?.let { Text(L10n.text("代码 {value}", it), style = MaterialTheme.typography.bodySmall) }
                        HorizontalDivider()
                        var showDetails by rememberSaveable(selected.id) { mutableStateOf(false) }
                        TextButton(onClick = { showDetails = !showDetails }) {
                            Text(if (showDetails) L10n.text("收起本机详情") else L10n.text("查看本机详情"))
                        }
                        if (showDetails) SelectionContainer { Text(selected.displayDetail(), style = MaterialTheme.typography.bodyMedium) }
                        Text(L10n.text("复制诊断会带上问题类别、操作 ID 和会话 ID。本机详情只在此处显示。"),
                            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        TextButton(onClick = {
                            scope.launch {
                                try { if (store.dismiss(selected)) selectedId = null else dismissFailure = true }
                                catch (error: CancellationException) { throw error }
                                catch (_: Exception) { dismissFailure = true }
                            }
                        }) { Text(L10n.text("移除这条记录")) }
                    }
                }
            } else if (records == null && !readFailure) {
                item { CircularProgressIndicator(Modifier.padding(24.dp)) }
            } else if (records?.isEmpty() == true && !readFailure && checking.isEmpty() && recoveries.values.all { it.isEmpty() } && recoveryFailures.isEmpty()) {
                item {
                    Text(L10n.text("暂无问题记录"), Modifier.padding(24.dp), style = MaterialTheme.typography.bodyLarge)
                }
            } else items(records.orEmpty(), key = { it.id }) { problem ->
                ListItem(headlineContent = { Text(problem.headline()) },
                    overlineContent = problem.context()?.let { context -> @Composable { Text(context) } },
                    supportingContent = {
                        val time = problemTime(problem)
                        Text(time, style = MaterialTheme.typography.bodySmall)
                    },
                    trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) },
                    modifier = Modifier.clickable { selectedId = problem.id })
                SettingsDivider(16)
            }
        }
    }
}

@Composable
private fun ProblemRecoveryActions(
    problem: ProblemRecord,
    peer: String,
    hub: DeviceHub,
    workspace: DeviceWorkspace,
    openConversation: (String, ConversationTarget.Existing) -> Unit,
) {
    val listing by workspace.listing.collectAsState()
    val buttons = if (problem.status == ProblemStatus.OPEN) {
        val settings = listing.runtimes.mapNotNull { runtime ->
            listing.executableIssue(runtime.id)?.let { runtime.id to (listing.redetectField(runtime) != null) }
        }.toMap()
        problemRecoveryButtons(problem.userFacing.recovery, problem.activity.id, canUsePeer = true, settings = settings)
    } else emptyList()
    val scope = rememberCoroutineScope()
    var recovering by remember(problem.id) { mutableStateOf(false) }
    var failure by remember(problem.id) { mutableStateOf<String?>(null) }
    var settings by remember(problem.id) { mutableStateOf<ProblemRecoveryButton.Settings?>(null) }
    settings?.let { selected ->
        DeviceExecutableSettings(workspace, selected.id, selected.redetect) { settings = null }
    }
    for (button in buttons) {
        TextButton(enabled = !recovering, onClick = {
            recovering = true
            failure = null
            scope.launch {
                try {
                    when (button) {
                        is ProblemRecoveryButton.Settings -> settings = button
                        ProblemRecoveryButton.Refresh, ProblemRecoveryButton.ReloadList -> {
                            if (!workspace.refresh()) {
                                val updated = workspace.listing.value
                                failure = updated.failure ?: updated.catalogFailure ?: L10n.text("无法更新会话列表")
                            }
                        }
                        is ProblemRecoveryButton.Conversation -> {
                            val listed = hub.requests.read(peer, NativeOperation.CONVERSATION_READ, button.id, "find-conversation") {
                                it.findConversation(button.id)
                            } ?: error(L10n.text("设备上找不到此会话"))
                            val conversation = listed.conversation
                            openConversation(peer, ConversationTarget.Existing(
                                conversation.runtimeId, conversation.id, conversation.title.localizedText,
                                listed.nativeId.takeIf(String::isNotBlank), listedUnread = listed.unread,
                            ))
                        }
                    }
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    failure = error.describe()
                } finally {
                    recovering = false
                }
            }
        }) { Text(L10n.text(button.label)) }
    }
    if (recovering) CircularProgressIndicator()
    failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
}

private fun problemTime(problem: ProblemRecord): String {
    val format = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.MEDIUM)
    val first = format.format(Date(problem.firstOccurredAtUnixMs))
    val last = format.format(Date(problem.lastOccurredAtUnixMs))
    val time = if (problem.firstOccurredAtUnixMs == problem.lastOccurredAtUnixMs) first
        else L10n.text("首次 {0}，末次 {1}", first, last)
    val count = L10n.text("发生 {value} 次", problem.occurrences)
    val status = when (problem.status) {
        ProblemStatus.OPEN, ProblemStatus.DISMISSED -> ""
        ProblemStatus.RECOVERED -> L10n.text("（已恢复）")
        ProblemStatus.SUPERSEDED -> L10n.text("（已结束）")
    }
    return L10n.text("{0}，{1}", count, time) + status
}
