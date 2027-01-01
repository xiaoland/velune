package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.BackgroundTaskInfo
import app.velune.bindings.conversation.BackgroundTaskOutput
import app.velune.bindings.conversation.BackgroundTaskOutputStatus
import app.velune.bindings.conversation.BackgroundTaskStatus

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun BackgroundTasksSheet(
    state: BackgroundTasksState,
    conversationId: String?,
    header: ConversationHeader,
    onDismiss: () -> Unit,
    onRefresh: (manual: Boolean) -> Unit,
    onLoadOutput: (String) -> Unit,
    onStop: (String) -> Unit,
) {
    val spacing = LocalAppearance.current.spacingScale
    val listed = state.list
    val connected = !header.connectionInterrupted
    LaunchedEffect(conversationId, connected) {
        if (connected) onRefresh(false)
    }
    val live = listed?.live == true && connected
    val tasks = listed?.tasks.orEmpty()
    val ordered = remember(tasks) { tasks.sortedByDescending { it.status.isActive } }
    val issue = listed?.issue?.let(L10n::diagnostic)
    var expandedId by remember(conversationId) { mutableStateOf<String?>(null) }
    val expanded = tasks.firstOrNull { it.id == expandedId }
    val outputStatus = expanded?.let { state.outputs[it.id]?.status }
    val canReadExpanded = live && expanded?.canReadOutput == true
    val outputFailed = expanded?.id in state.outputFailures
    val latestLoadOutput by rememberUpdatedState(onLoadOutput)

    LaunchedEffect(expanded?.id, canReadExpanded, outputStatus, outputFailed) {
        if (expanded == null || !canReadExpanded || outputFailed) return@LaunchedEffect
        if (outputStatus == null) latestLoadOutput(expanded.id)
    }

    ModalBottomSheet(
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        onDismissRequest = onDismiss,
    ) {
        Row(
            Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(L10n.text("后台任务"), style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f))
            IconButton(onClick = { onRefresh(true) }, enabled = connected && !state.refreshing) {
                if (state.refreshing) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                } else {
                    Icon(Icons.Filled.Refresh, contentDescription = L10n.text("刷新后台任务"))
                }
            }
        }
        header.connection.summary?.let { BackgroundTaskNote(it, Modifier.padding(horizontal = 24.dp, vertical = 8.dp)) }
        state.failure?.let { Banner(it) }
        LazyColumn(Modifier.navigationBarsPadding().padding(bottom = 16.dp * spacing)) {
            if (issue != null) {
                item { BackgroundTaskNote(issue, Modifier.padding(horizontal = 24.dp, vertical = 8.dp * spacing)) }
            }
            if (connected && listed?.managedElsewhere == true && issue == null && state.failure == null) {
                item {
                    BackgroundTaskNote(
                        L10n.text("此会话正在其他位置运行，后台任务由那里管理。"),
                        Modifier.padding(horizontal = 24.dp, vertical = 8.dp * spacing),
                    )
                }
            } else if (connected && ordered.isEmpty() && issue == null && state.failure == null) {
                item {
                    BackgroundTaskNote(
                        if (state.loading) L10n.text("正在读取后台任务…") else L10n.text("没有后台任务"),
                        Modifier.padding(horizontal = 24.dp, vertical = 12.dp * spacing),
                    )
                }
            }
            items(ordered, key = { it.id }) { task ->
                val isExpanded = task.id == expandedId
                val status = if (!live && task.status.isActive) BackgroundTaskStatus.UNKNOWN else task.status
                BackgroundTaskRow(
                    task = task,
                    status = status,
                    expanded = isExpanded,
                    stopping = task.id in state.stoppingIds,
                    canStop = live && task.canStop,
                    onToggle = {
                        expandedId = if (isExpanded) null else task.id
                        if (!isExpanded && live && task.canReadOutput) onLoadOutput(task.id)
                    },
                    onStop = { onStop(task.id) },
                )
                if (isExpanded) {
                    BackgroundTaskOutputPanel(
                        output = state.outputs[task.id],
                        canRead = live && task.canReadOutput,
                        loading = task.id in state.loadingOutputs,
                        failure = state.outputFailures[task.id],
                        onRead = { onLoadOutput(task.id) },
                    )
                }
                HorizontalDivider(Modifier.padding(horizontal = 16.dp))
            }
        }
    }
}

@Composable
private fun BackgroundTaskRow(
    task: BackgroundTaskInfo,
    status: BackgroundTaskStatus,
    expanded: Boolean,
    stopping: Boolean,
    canStop: Boolean,
    onToggle: () -> Unit,
    onStop: () -> Unit,
) {
    val spacing = LocalAppearance.current.spacingScale
    val (label, tone) = when (status) {
        BackgroundTaskStatus.RUNNING -> L10n.text("运行中") to Tone.Active
        BackgroundTaskStatus.STOPPING -> L10n.text("正在停止") to Tone.Attention
        BackgroundTaskStatus.COMPLETED -> L10n.text("已完成") to Tone.Positive
        BackgroundTaskStatus.FAILED -> L10n.text("失败") to Tone.Negative
        BackgroundTaskStatus.CANCELLED -> L10n.text("已停止") to Tone.Neutral
        BackgroundTaskStatus.UNKNOWN -> L10n.text("状态未知") to Tone.Neutral
    }
    val kind = when (task.kind) {
        "shell", "local_bash", "run" -> "Shell"
        "monitor" -> L10n.text("监视任务")
        "mcp_task" -> L10n.text("MCP 任务")
        else -> null
    }
    Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        ListItem(
            headlineContent = {
                Text(
                    task.title.ifBlank { task.kind.ifBlank { L10n.text("后台任务") } },
                    maxLines = if (expanded) Int.MAX_VALUE else 2,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            supportingContent = {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp * spacing), verticalAlignment = Alignment.CenterVertically) {
                    StatusDot(tone, size = 6.dp)
                    Text(label)
                    kind?.let { Text(it) }
                }
            },
            trailingContent = { Icon(if (expanded) Icons.Filled.ExpandLess else Icons.Filled.ExpandMore, contentDescription = null) },
            colors = ListItemDefaults.colors(containerColor = Color.Transparent),
            modifier = Modifier.weight(1f).clickable(
                onClickLabel = if (expanded) L10n.text("收起任务输出") else L10n.text("查看任务输出"),
                onClick = onToggle,
            ),
        )
        if (task.status == BackgroundTaskStatus.RUNNING && task.canStop) {
            TextButton(onClick = onStop, enabled = canStop && !stopping) {
                Text(if (stopping) L10n.text("正在停止") else L10n.text("停止"))
            }
        }
    }
}

@Composable
private fun BackgroundTaskOutputPanel(
    output: BackgroundTaskOutput?,
    canRead: Boolean,
    loading: Boolean,
    failure: String?,
    onRead: () -> Unit,
) {
    val spacing = LocalAppearance.current.spacingScale
    Column(Modifier.fillMaxWidth().padding(start = 24.dp, end = 24.dp, bottom = 12.dp * spacing)) {
        when {
            loading || canRead && output?.status == BackgroundTaskOutputStatus.CHECKING && failure == null -> {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp * spacing), verticalAlignment = Alignment.CenterVertically) {
                    CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    BackgroundTaskNote(L10n.text("正在读取输出…"))
                }
            }
            failure != null -> {
                BackgroundTaskNote(failure)
                if (canRead) TextButton(onClick = onRead) { Text(L10n.text("重试")) }
            }
            output?.status == BackgroundTaskOutputStatus.READY -> BackgroundTaskOutputText(output)
            output?.status == BackgroundTaskOutputStatus.FAILED -> {
                BackgroundTaskNote(output.issue?.let(L10n::diagnostic) ?: L10n.text("无法读取任务输出"))
                if (canRead) TextButton(onClick = onRead) { Text(L10n.text("重试")) }
            }
            canRead -> TextButton(onClick = onRead) { Text(L10n.text("读取输出")) }
            else -> BackgroundTaskNote(L10n.text("当前没有可读取的输出"))
        }
    }
}

@Composable
private fun BackgroundTaskOutputText(output: BackgroundTaskOutput) {
    if (output.text.isEmpty()) {
        BackgroundTaskNote(L10n.text("暂时没有输出"))
        return
    }
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    val copy = rememberCopy()
    val bytes = remember(output.text) { output.text.toByteArray(Charsets.UTF_8).size }
    val sizeLabel = if (output.truncated) L10n.text("{value} 字节（已截取）", bytes) else L10n.text("{value} 字节", bytes)
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.small,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column {
            Row(
                Modifier.fillMaxWidth().padding(start = 12.dp * spacing),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                BackgroundTaskNote(sizeLabel, Modifier.weight(1f))
                CopyIconButton(MaterialTheme.typography.bodySmall, L10n.text("复制输出")) {
                    copy(output.text)
                }
            }
            SelectionContainer {
                Text(
                    output.text,
                    modifier = Modifier.horizontalScroll(rememberScrollState())
                        .padding(start = 12.dp * spacing, end = 12.dp * spacing, bottom = 12.dp * spacing),
                    softWrap = false,
                    style = BaseTypography.bodySmall.scaled(appearance.codeScale),
                    fontFamily = FontFamily.Monospace,
                )
            }
        }
    }
}

@Composable
private fun BackgroundTaskNote(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}
