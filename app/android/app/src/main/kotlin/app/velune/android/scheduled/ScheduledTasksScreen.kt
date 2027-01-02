package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.velune.bindings.application.SchedulePattern
import app.velune.bindings.application.ScheduledRun
import app.velune.bindings.application.ScheduledRunPhase
import app.velune.bindings.application.ScheduledTarget
import app.velune.bindings.application.ScheduledTask
import app.velune.bindings.application.ScheduledTaskStatus
import app.velune.bindings.conversation.ModelSelection
import kotlinx.coroutines.CancellationException
import app.velune.bindings.application.DataTopic
import kotlinx.coroutines.launch
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit

internal class ScheduledTasksActions(
    val back: () -> Unit,
    val toggle: (ScheduledTaskKey, Boolean) -> Unit = { _, _ -> },
    val runOnce: (ScheduledTaskKey) -> Unit = {},
    val openResult: (String, ConversationTarget.Existing) -> Unit = { _, _ -> },
    val refresh: (() -> Unit)? = null,
    val readPattern: suspend (ScheduledTaskKey, ScheduledRule) -> Boolean = { _, _ -> false },
    val metadata: @Composable (ScheduledDevice, ScheduledTask) -> ScheduledTaskMetadata = { _, task ->
        scheduledTaskMetadata(task, DeviceListing())
    },
)

@Composable
internal fun ScheduledTasksScreen(
    model: ScheduledTasksModel,
    hub: DeviceHub,
    workspace: (String) -> DeviceWorkspace,
    refresh: () -> Unit,
    back: () -> Unit,
    open: (String, ConversationTarget.Existing) -> Unit,
) {
    val devices by model.devices.collectAsState()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val snackbars = LocalAppSnackbars.current
    val peers = devices.keys
    LaunchedEffect(hub, peers) { hub.view(peers) }
    val connectedPeers = devices.values.filter { it.connection.onlineEpoch != null }
        .associate { it.connection.peer to it.connection.onlineEpoch }
    LaunchedEffect(model, hub, lifecycle, connectedPeers) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            for (peer in connectedPeers.keys) {
                launch {
                    hub.requests.dataChanges(peer, DataTopic.SCHEDULED_TASKS).collect {
                        model.refresh(peer)
                    }
                }
            }
        }
    }
    LaunchedEffect(model) { model.notices.collect { snackbars.state.showSnackbar(it, withDismissAction = true) } }
    ScheduledTasksContent(
        scheduledGroups(devices.values),
        ScheduledTasksActions(
            back, model::setEnabled, model::runOnce, open, refresh, model::readPattern,
            metadata = { group, task -> LoadScheduledTaskMetadata(hub, workspace(group.connection.peer), group.connected, task) },
        ),
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ScheduledTasksContent(groups: List<ScheduledDevice>, actions: ScheduledTasksActions) {
    var selectedDevice by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedTask by rememberSaveable { mutableStateOf<String?>(null) }
    val group = groups.firstOrNull { it.connection.peer == selectedDevice }
    val task = group?.snapshot?.tasks?.firstOrNull { it.id == selectedTask }
    val selected = selectedDevice != null && selectedTask != null
    val back = {
        if (selected) {
            selectedDevice = null
            selectedTask = null
        } else actions.back()
    }
    BackHandler(enabled = selected, onBack = back)
    val listState = rememberLazyListState()
    val snackbars = LocalAppSnackbars.current

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(task?.name ?: if (selected) L10n.text("任务详情") else L10n.text("定时任务"), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                navigationIcon = {
                    IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) }
                },
                actions = {
                    if (actions.refresh != null && (!selected || group?.failure != null)) {
                        IconButton(onClick = actions.refresh, enabled = groups.any { it.connected && !it.loading }) {
                            Icon(Icons.Filled.Refresh, contentDescription = L10n.text("刷新定时任务"))
                        }
                    }
                },
            )
        },
        snackbarHost = snackbars.host,
        bottomBar = {
            if (selected && group != null && task != null) {
                Surface {
                    Column(
                        Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 16.dp, vertical = 8.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        val reason = group.runIssue(task)
                        Button(
                            onClick = { actions.runOnce(ScheduledTaskKey(group.connection.peer, task.id)) },
                            enabled = reason == null,
                            modifier = Modifier.fillMaxWidth(),
                        ) { Text(L10n.text("立即运行一次")) }
                        reason?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                    }
                }
            }
        },
    ) { padding ->
        val body = Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding)
        when {
            selected && group != null && task != null -> ScheduledTaskDetail(group, task, actions, body)
            selected -> Box(body, contentAlignment = Alignment.Center) {
                EmptyState(Icons.Outlined.Schedule, L10n.text("任务已不可用"))
            }
            groups.isEmpty() -> Box(body, contentAlignment = Alignment.Center) {
                EmptyState(Icons.Outlined.Schedule, L10n.text("没有可用的执行设备"))
            }
            groups.all { it.listedNow && it.failure == null && it.snapshot?.tasks?.isEmpty() == true } ->
                Box(body, contentAlignment = Alignment.Center) {
                    EmptyState(Icons.Outlined.Schedule, L10n.text("还没有定时任务"), L10n.text("在执行设备上创建后会显示在这里"))
                }
            else -> LazyColumn(state = listState, modifier = body) {
                for (device in groups) {
                    val peer = device.connection.peer
                    if (groups.size > 1 || !device.connected) item(key = "device/$peer") { SectionHeader(device.connection.name) }
                    if (!device.connected) {
                        item(key = "offline/$peer") {
                            val notice = when {
                                device.snapshot == null -> L10n.text("设备离线，连接后可查看任务")
                                device.tasks.isEmpty() -> L10n.text("设备离线，上次读取时没有定时任务")
                                else -> L10n.text("设备离线，显示上次读取的任务")
                            }
                            ListItem(headlineContent = { Text(notice) })
                        }
                    } else if (device.failure != null) {
                        item(key = "error/$peer") { ListItem(headlineContent = { Text(device.failure) }) }
                    } else if (!device.listedNow) {
                        item(key = "loading/$peer") {
                            ListItem(headlineContent = { Text(L10n.text("正在读取定时任务")) }, leadingContent = { CircularProgressIndicator() })
                        }
                    } else if (device.tasks.isEmpty()) {
                        item(key = "empty/$peer") { ListItem(headlineContent = { Text(L10n.text("还没有定时任务")) }) }
                    }
                    items(device.tasks, key = { "task/$peer/${it.id}" }) { entry ->
                        val key = ScheduledTaskKey(peer, entry.id)
                        ScheduledTaskRow(
                            device, entry, actions, key,
                            open = { selectedDevice = peer; selectedTask = entry.id },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ScheduledTaskRow(
    group: ScheduledDevice,
    task: ScheduledTask,
    actions: ScheduledTasksActions,
    key: ScheduledTaskKey,
    open: () -> Unit,
) {
    val status = group.runs(task.id).firstOrNull()?.phase.toStatus()
    val checked = group.checked(task)
    val colors = MaterialTheme.colorScheme
    val labelColor = if (checked) colors.onSurface else colors.onSurfaceVariant
    val supporting = colors.onSurfaceVariant
    val pattern = scheduledPattern(group, task, actions)
    val timing = group.timing(task)
    ListItem(
        modifier = Modifier.clickable(role = Role.Button, onClick = open),
        headlineContent = { Text(task.name, color = labelColor) },
        supportingContent = {
            Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(listOfNotNull(pattern, timing).joinToString(L10n.text("，")), color = supporting)
                if (group.listedNow) group.enableIssue(task)?.let { Text(L10n.text("暂时无法启用：{value}", it), color = colors.error) }
                ScheduledStatus(status, color = if (status.tone == Tone.Negative) colors.error else supporting)
            }
        },
        trailingContent = { ScheduledTaskSwitch(group, task, key, actions) },
    )
}

private fun ScheduledDevice.timing(task: ScheduledTask): String? = when {
    task.id in changes -> runIssue(task)
    !checked(task) && task.status == ScheduledTaskStatus.NEEDS_CONFIGURATION -> L10n.text("待配置")
    !checked(task) -> L10n.text("已暂停")
    task.nextRunAtUnixMs != null -> L10n.text("下次{value}", scheduledTime(checkNotNull(task.nextRunAtUnixMs)))
    else -> L10n.text("暂无下次运行")
}

@Composable
private fun ScheduledTaskSwitch(group: ScheduledDevice, task: ScheduledTask, key: ScheduledTaskKey, actions: ScheduledTasksActions) {
    Switch(
        checked = group.checked(task),
        onCheckedChange = { actions.toggle(key, it) },
        enabled = group.canToggle(task),
        modifier = Modifier.semantics { contentDescription = L10n.text("启用{value}", task.name) },
    )
}

@Composable
private fun ScheduledTaskDetail(
    group: ScheduledDevice,
    task: ScheduledTask,
    actions: ScheduledTasksActions,
    modifier: Modifier,
) {
    val metadata = actions.metadata(group, task)
    val pattern = scheduledPattern(group, task, actions)
    val runs = group.runs(task.id)
    LazyColumn(modifier) {
        item {
            val zoneLabel = task.timeZone.takeUnless { it == ZoneId.systemDefault().id }
            ListItem(
                headlineContent = { Text(if (zoneLabel == null) pattern else L10n.text("{0}（{1}）", pattern, zoneLabel)) },
                supportingContent = {
                    Column {
                        if (task.id !in group.changes) group.timing(task)?.let { Text(it) }
                        if (group.listedNow) {
                            group.failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                            group.enableIssue(task)?.let { Text(L10n.text("暂时无法启用：{value}", it), color = MaterialTheme.colorScheme.error) }
                        }
                    }
                },
                trailingContent = { ScheduledTaskSwitch(group, task, ScheduledTaskKey(group.connection.peer, task.id), actions) },
            )
            DetailValue(L10n.text("所属设备"), group.connection.name)
            DetailValue(L10n.text("项目"), metadata.project)
            DetailValue(L10n.text("代理与模型"), L10n.text("{0}，{1}", metadata.agent, metadata.model))
        }
        item {
            Text(L10n.text("最近运行"), style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.padding(start = 16.dp, top = 16.dp, bottom = 4.dp).semantics { heading() })
            if (runs.isEmpty()) {
                Text(L10n.text("从未运行"), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp))
            }
        }
        items(runs, key = ScheduledRun::id) { run ->
            val status = run.phase.toStatus()
            val id = run.conversationId
            val open = if (id == null) Modifier else Modifier.clickable(role = Role.Button) {
                actions.openResult(group.connection.peer, ConversationTarget.Existing(run.runtimeId, id, task.name))
            }
            ListItem(
                modifier = open,
                headlineContent = { Text(scheduledTime(run.dueAtUnixMs)) },
                supportingContent = {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        ScheduledStatus(status)
                        run.detail?.takeIf(String::isNotBlank)?.let { Text(L10n.diagnostic(it)) }
                    }
                },
                trailingContent = if (id == null) null else {
                    { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = L10n.text("打开结果会话")) }
                },
            )
        }
    }
}

@Composable
private fun DetailValue(label: String, value: String) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(horizontal = 16.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, modifier = Modifier.weight(1f), textAlign = TextAlign.End, style = MaterialTheme.typography.bodyLarge)
    }
}

@Composable
private fun scheduledPattern(group: ScheduledDevice, task: ScheduledTask, actions: ScheduledTasksActions): String {
    val peer = group.connection.peer
    val rule = task.rule
    val pattern = group.patterns[rule]
    var failed by remember(peer, rule, group.connection.onlineEpoch) { mutableStateOf(false) }
    LaunchedEffect(peer, rule, group.connection.onlineEpoch, pattern) {
        if (group.connected && pattern == null) failed = !actions.readPattern(ScheduledTaskKey(peer, task.id), rule)
    }
    return pattern?.label() ?: if (!group.connected || failed) L10n.text("排程暂不可读") else L10n.text("正在读取排程")
}

private fun weekdayName(day: Int): String? = when (day) {
    1 -> L10n.text("一")
    2 -> L10n.text("二")
    3 -> L10n.text("三")
    4 -> L10n.text("四")
    5 -> L10n.text("五")
    6 -> L10n.text("六")
    7 -> L10n.text("日")
    else -> null
}

private fun SchedulePattern.label(): String {
    fun time(hour: UByte, minute: UByte) = "${hour.toString().padStart(2, '0')}:${minute.toString().padStart(2, '0')}"
    return when (this) {
        is SchedulePattern.Daily -> L10n.text("每天 {value}", time(hour, minute))
        is SchedulePattern.Weekly -> {
            val days = weekdays.asSequence().mapNotNull { weekdayName(it.toInt()) }.joinToString(L10n.text("、"))
            L10n.text("每周{0} {1}", days, time(hour, minute))
        }
        is SchedulePattern.Hourly -> if (interval.toInt() == 1) L10n.text("每小时") else L10n.text("每 {value} 小时", interval)
        SchedulePattern.Custom -> L10n.text("自定义排程")
    }
}

private val scheduledClock = DateTimeFormatter.ofPattern("HH:mm")

internal fun scheduledTime(unixMs: Long, zone: ZoneId = ZoneId.systemDefault(), today: LocalDate = LocalDate.now(zone)): String {
    val time = Instant.ofEpochMilli(unixMs).atZone(zone)
    val dayOffset = ChronoUnit.DAYS.between(today, time.toLocalDate())
    val date = when {
        time.year != today.year -> L10n.text("{0}年{1}月{2}日", time.year, time.monthValue, time.dayOfMonth)
        dayOffset == 0L -> L10n.text("今天")
        dayOffset == 1L -> L10n.text("明天")
        dayOffset == -1L -> L10n.text("昨天")
        dayOffset in -6L..6L -> L10n.text("周{value}", checkNotNull(weekdayName(time.dayOfWeek.value)))
        else -> L10n.text("{0}月{1}日", time.monthValue, time.dayOfMonth)
    }
    return "$date ${time.format(scheduledClock)}"
}

private data class ScheduledStatus(val label: String, val tone: Tone)

private fun ScheduledRunPhase?.toStatus(): ScheduledStatus = when (this) {
    ScheduledRunPhase.WAITING -> ScheduledStatus(L10n.text("等待执行"), Tone.Attention)
    ScheduledRunPhase.DISPATCHING -> ScheduledStatus(L10n.text("正在派发"), Tone.Attention)
    ScheduledRunPhase.RUNNING -> ScheduledStatus(L10n.text("运行中"), Tone.Attention)
    ScheduledRunPhase.COMPLETED -> ScheduledStatus(L10n.text("成功"), Tone.Positive)
    ScheduledRunPhase.FAILED -> ScheduledStatus(L10n.text("失败"), Tone.Negative)
    ScheduledRunPhase.OUTCOME_UNKNOWN -> ScheduledStatus(L10n.text("结果待核查"), Tone.Attention)
    ScheduledRunPhase.SKIPPED -> ScheduledStatus(L10n.text("已跳过"), Tone.Neutral)
    null -> ScheduledStatus(L10n.text("从未运行"), Tone.Neutral)
}

@Composable
private fun ScheduledStatus(status: ScheduledStatus, color: Color = status.tone.color()) {
    Row(horizontalArrangement = Arrangement.spacedBy(7.dp), verticalAlignment = Alignment.CenterVertically) {
        StatusDot(status.tone, size = 7.dp)
        Text(status.label, color = color)
    }
}

internal data class ScheduledTaskMetadata(val project: String, val agent: String, val model: String)

internal fun scheduledTaskMetadata(
    task: ScheduledTask, listing: DeviceListing, targetDirectory: String? = null, managedModelName: String? = null,
): ScheduledTaskMetadata {
    val runtime = task.target.runtimeId()
    val project = when (val target = task.target) {
        is ScheduledTarget.NewConversation -> target.workingDirectories.takeIf { it.isNotEmpty() }
            ?.joinToString("\n", transform = listing::projectName) ?: L10n.text("代理默认目录")
        is ScheduledTarget.ExistingConversation -> {
            val listed = listing.conversations.firstOrNull { it.conversation.id == target.conversationId }
            (listed?.project ?: listed?.conversation?.cwd ?: targetDirectory)?.let(listing::projectName) ?: L10n.text("会话项目不可用")
        }
    }
    val model = when (val selection = task.model) {
        is ModelSelection.Managed -> managedModelName ?: selection.modelRecordKey
        is ModelSelection.Native -> selection.modelId
        null -> if (task.target is ScheduledTarget.ExistingConversation) L10n.text("沿用会话设置") else L10n.text("代理默认模型")
    }
    return ScheduledTaskMetadata(project, listing.harnessLabels[runtime]?.name ?: L10n.text("代理不可用"), model)
}

private fun ScheduledTarget.runtimeId(): String = when (this) {
    is ScheduledTarget.ExistingConversation -> runtimeId
    is ScheduledTarget.NewConversation -> runtimeId
}

@Composable
private fun LoadScheduledTaskMetadata(
    hub: DeviceHub, workspace: DeviceWorkspace, connected: Boolean, task: ScheduledTask,
): ScheduledTaskMetadata {
    val listing by workspace.listing.collectAsState()
    val target = task.target
    val peer = workspace.peer
    val runtime = target.runtimeId()
    val selected = task.model
    val existing = target as? ScheduledTarget.ExistingConversation
    val listed = listing.conversations.any { it.conversation.id == existing?.conversationId }
    var directory by remember(peer, target) { mutableStateOf<String?>(null) }
    var modelName by remember(peer, target, selected) { mutableStateOf<String?>(null) }
    LaunchedEffect(workspace, connected) {
        if (connected) workspace.ensureCatalog()
    }
    LaunchedEffect(peer, target, connected, listed) {
        if (existing != null && connected && !listed) {
            directory = readScheduledMetadata {
                hub.requests.read(peer, NativeOperation.READ, existing.conversationId) {
                    it.readConversation(runtime, existing.conversationId).snapshot?.conversation?.cwd
                }
            }
        }
    }
    LaunchedEffect(peer, target, selected, connected) {
        if (selected == null || !connected) return@LaunchedEffect
        suspend fun read(mode: app.velune.bindings.application.RuntimeModelReadMode) {
            val name = readScheduledMetadata {
                val models = hub.requests.read(peer, NativeOperation.READ) {
                    it.runtimeModelObservation(runtime, existing?.conversationId, null, null, mode)
                }.lastGood?.models.orEmpty()
                app.velune.bindings.application.runtimeModelEntry(selected, models)?.name
            }
            if (name != null) modelName = name
        }
        read(app.velune.bindings.application.RuntimeModelReadMode.AUTOMATIC)
        hub.requests.dataChanges(peer, DataTopic.RUNTIME_MODELS).collect {
            read(app.velune.bindings.application.RuntimeModelReadMode.OBSERVE)
        }
    }
    return scheduledTaskMetadata(task, listing, directory, modelName)
}

private suspend fun <T> readScheduledMetadata(read: suspend () -> T): T? = try {
    read()
} catch (error: CancellationException) {
    throw error
} catch (_: Exception) {
    null
}
