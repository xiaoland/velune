package app.velune.android

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Error
import androidx.compose.material.icons.filled.PanTool
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.velune.bindings.application.ConversationGroupSignals
import app.velune.bindings.application.ConversationListIndicator
import app.velune.bindings.application.ConversationRunIndicator
import app.velune.bindings.application.conversationGroupRunIndicator
import app.velune.bindings.application.ConversationGroupKey

@Composable
internal fun SessionGroupHeader(
    section: SessionSection,
    showDevice: Boolean,
    canFold: Boolean,
    create: (() -> Unit)? = null,
    markAllRead: (() -> Unit)? = null,
    markAllReadRunning: Boolean = false,
    markAllReadFailure: String? = null,
    toggle: () -> Unit,
) {
    val interaction = if (canFold) Modifier.clickable(onClick = toggle) else Modifier
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).then(interaction).semantics {
            heading()
            if (canFold) stateDescription = if (section.collapsed) L10n.text("已折叠") else L10n.text("已展开")
        }.padding(horizontal = 16.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (section.pages.single().id.group is ConversationGroupKey.Runtime) {
            HarnessBadge(section.agent, size = with(LocalDensity.current) { 24.sp.toDp() }, adjacentTitle = section.title)
        }
        Column(Modifier.weight(1f)) {
            Text(section.title, style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
            section.projectQualifier?.let {
                Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            }
            if (showDevice && section.device != null) {
                LocationMetadata(null, section.device, null, MaterialTheme.typography.labelSmall)
            }
            if (markAllReadFailure != null) {
                Text(markAllReadFailure, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error,
                    maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
        if (markAllRead != null) {
            if (markAllReadRunning) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
            else TextButton(onClick = markAllRead, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Text(if (markAllReadFailure == null) L10n.text("全部已读") else L10n.text("重试"))
            }
        }
        if (create != null) {
            IconButton(onClick = create) {
                Icon(Icons.Filled.Add, contentDescription = L10n.text("在{value}中新建会话", section.title), Modifier.size(20.dp))
            }
        }
        if (section.collapsed) section.signals?.let { FoldedGroupSignals(it) }
        Text(section.total.toString(), style = MaterialTheme.typography.labelMedium.copy(fontFeatureSettings = "tnum"),
            maxLines = 1, color = MaterialTheme.colorScheme.onSurfaceVariant)
        if (canFold) Icon(if (section.collapsed) Icons.Filled.KeyboardArrowDown else Icons.Filled.KeyboardArrowUp, null, Modifier.size(24.dp))
        else Spacer(Modifier.size(24.dp)) // Search can mix foldable and static sections in one list.
    }
}

@Composable
private fun FoldedGroupSignals(signals: ConversationGroupSignals) {
    val label = foldedGroupSignalLabel(signals) ?: return
    Row(
        Modifier.semantics(mergeDescendants = true) { contentDescription = label },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (signals.waiting > 0u) Icon(Icons.Filled.PanTool, null, Modifier.size(14.dp), tint = Tone.Attention.color())
        when (conversationGroupRunIndicator(signals)) {
            ConversationRunIndicator.RUNNING -> CircularProgressIndicator(Modifier.size(12.dp), strokeWidth = 1.5.dp)
            ConversationRunIndicator.BACKGROUND -> Icon(Icons.Outlined.Terminal, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
            else -> Unit
        }
        if (signals.failed > 0u) Icon(Icons.Filled.Error, null, Modifier.size(14.dp), tint = Tone.Negative.color())
        if (signals.unread > 0u) StatusDot(Tone.Active, size = 7.dp)
    }
}

internal fun foldedGroupSignalLabel(signals: ConversationGroupSignals): String? = listOfNotNull(
    signals.waiting.takeIf { it > 0u }?.let { L10n.text("{value} 个会话等待你处理", it.toString()) },
    signals.running.takeIf { it > 0u }?.let { L10n.text("{value} 个正在运行", it.toString()) },
    signals.backgroundRunning.takeIf { it > 0u }?.let { L10n.text("{value} 个会话后台仍在运行", it.toString()) },
    signals.failed.takeIf { it > 0u }?.let { L10n.text("{value} 个未读的失败会话", it.toString()) },
    signals.unread.takeIf { it > 0u }?.let { L10n.text("{value} 个未读", it.toString()) },
).joinToString(L10n.text("，")).ifEmpty { null }

@Composable
internal fun SectionHeader(title: String) {
    Text(
        title, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.fillMaxWidth().semantics { heading() }
            .padding(start = 16.dp, end = 16.dp, top = 12.dp * LocalAppearance.current.spacingScale, bottom = 4.dp),
    )
}

@Composable
internal fun DeviceNotice(device: String, status: DeviceStatus, onRetry: () -> Unit, refreshing: Boolean, retrying: Boolean = false, problems: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp * LocalAppearance.current.spacingScale),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        StatusDot(status.tone, size = 7.dp)
        Text(
            L10n.text("{0}：{1}", device, status.text),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.weight(1f).padding(start = 8.dp),
        )
        if (status.tone == Tone.Attention) {
            if (retrying) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
            else TextButton(onClick = onRetry, enabled = !refreshing) { Text(L10n.text("重试连接")) }
        }
        if (status.tone == Tone.Negative) {
            if (retrying) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
            else TextButton(onClick = onRetry, enabled = !refreshing, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Text(L10n.text("重试"))
            }
            TextButton(onClick = problems, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Text(if (status.detail == null) L10n.text("查看问题") else L10n.text("错误详情"))
            }
        }
    }
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun SessionItem(
    row: SessionRow,
    fork: ForkNode?,
    toggleFork: () -> Unit,
    showDevice: Boolean,
    showProject: Boolean,
    modifier: Modifier = Modifier,
    move: SessionMove? = null,
    pending: ConversationModel? = null,
    write: SessionWriteFeedback? = null,
    retryWrite: (() -> Unit)? = null,
    open: () -> Unit,
    longPress: (() -> Unit)?,
    manage: (SessionManagementAction) -> Unit,
) {
    val listed = row.listed
    val marks = row.trailingIndicator.rowMarks()
    val progress = pending?.state?.collectAsState()?.value?.pendingLabel
    val status = when {
        progress != null -> progress to Tone.Active
        row.waiting -> L10n.text("等待回应") to Tone.Attention
        listed.failed && listed.status != app.velune.bindings.application.ConversationActivityStatus.ACTIVE -> L10n.text("失败") to Tone.Negative
        else -> null
    }
    val device = row.device.takeIf { showDevice }
    val environment = row.runtime?.customEnvironmentName
    val project = row.project.takeIf { showProject }
    val managementActions = if (longPress == null || write?.running == true) emptyList() else row.managementActions()
    val writeStatus = write?.failure?.let { it to Tone.Negative }
    ListItem(
        leadingContent = { HarnessBadge(row.runtime, size = SessionAvatarSize) },
        headlineContent = {
            Text(row.title, fontWeight = if (marks.unread) FontWeight.SemiBold else null, maxLines = 1, overflow = TextOverflow.Ellipsis)
        },
        supportingContent = if (status == null && writeStatus == null && project == null && device == null && environment == null) null else ({
            LocationMetadata(project, device, environment, MaterialTheme.typography.bodyMedium, writeStatus ?: status,
                deviceFirst = row.deviceNameAmbiguous)
        }),
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (write?.running == true) {
                    CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                } else if (write?.failure != null && retryWrite != null) {
                    IconButton(onClick = retryWrite, modifier = Modifier.size(40.dp)) {
                        Icon(Icons.Filled.Refresh, contentDescription = L10n.text("重试"), modifier = Modifier.size(18.dp), tint = Tone.Negative.color())
                    }
                }
                if (fork?.canFold == true) ForkToggle(fork, toggleFork)
                SessionStatusMark(marks, listed.failed)
            }
        },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = modifier.sessionOrderKeys(move).forkStems(fork, MaterialTheme.colorScheme.outlineVariant)
            .padding(start = ForkIndent * (fork?.depth ?: 0))
            .heightIn(min = 72.dp)
            .combinedClickable(
                onClick = open, onLongClickLabel = L10n.text("整理会话"),
                onLongClick = longPress.takeIf { managementActions.isNotEmpty() && move?.canDrag != true },
            )
            .semantics {
                if (marks.unread) row.unreadStateDescription?.let { stateDescription = it }
                val primaryActions = managementActions.filter { action ->
                    action == SessionManagementAction.Stop || action == SessionManagementAction.Resume ||
                        action == SessionManagementAction.Archive || action == SessionManagementAction.Unarchive
                }
                customActions = buildList {
                    if (longPress != null && managementActions.isNotEmpty()) {
                        add(CustomAccessibilityAction(L10n.text("整理会话")) { longPress(); true })
                    }
                    if (move?.canMoveUp == true) add(CustomAccessibilityAction(L10n.text("上移")) { move.step(-1) })
                    if (move?.canMoveDown == true) add(CustomAccessibilityAction(L10n.text("下移")) { move.step(1) })
                    primaryActions.forEach { action -> add(CustomAccessibilityAction(action.label) { manage(action); true }) }
                }
            },
    )
}

@Composable
private fun SessionStatusMark(marks: SessionRowMarks, failed: Boolean) {
    // One stable slot, with an opaque ring separating the unread badge from the symbol.
    Box(Modifier.size(18.dp), contentAlignment = Alignment.Center) {
        when {
            marks.waiting -> Icon(Icons.Filled.PanTool, L10n.text("等待你处理"), Modifier.size(14.dp), tint = Tone.Attention.color())
            marks.spinning -> CircularProgressIndicator(
                Modifier.size(14.dp).semantics { contentDescription = L10n.text("运行中") },
                strokeWidth = 1.5.dp,
            )
            marks.backgroundLabel != null ->
                Icon(Icons.Outlined.Terminal, marks.backgroundLabel, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        val tone = if (failed) Tone.Negative else Tone.Active
        if (marks.unreadBadge) {
            Box(
                Modifier.align(Alignment.TopEnd).size(8.dp)
                    .background(MaterialTheme.colorScheme.surface, CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                StatusDot(tone, size = 6.dp)
            }
        } else if (marks.unread) {
            StatusDot(tone)
        }
    }
}

@Composable
private fun ForkToggle(fork: ForkNode, toggle: () -> Unit) {
    val label = if (fork.expanded) L10n.text("收起分支") else L10n.text("展开分支，另有 {value} 个分叉", fork.hiddenDescendants)
    Row(
        Modifier.clip(CircleShape).clickable(onClickLabel = label, onClick = toggle)
            .heightIn(min = 48.dp).widthIn(min = 48.dp).padding(horizontal = 8.dp)
            .semantics(mergeDescendants = true) { stateDescription = if (fork.expanded) L10n.text("分支已展开") else L10n.text("分支已收起") },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        if (!fork.expanded) {
            Text("+${fork.hiddenDescendants}", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Icon(
            if (fork.expanded) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown, contentDescription = null,
            tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(20.dp),
        )
    }
}

private fun Modifier.forkStems(fork: ForkNode?, color: Color): Modifier = if (fork == null) this else drawBehind {
    val stroke = 1.dp.toPx()
    val avatar = SessionAvatarSize.toPx()
    val centerY = size.height / 2
    fun column(depth: Int) = (16.dp + ForkIndent * depth).toPx() + avatar / 2
    fork.continuations.forEachIndexed { index, continues ->
        if (continues) column(index).let { x -> drawLine(color, Offset(x, 0f), Offset(x, size.height), stroke) }
    }
    if (fork.depth > 0) {
        val x = column(fork.depth - 1)
        drawLine(color, Offset(x, 0f), Offset(x, if (fork.continuesBelow) size.height else centerY), stroke)
        val avatarStart = (16.dp + ForkIndent * fork.depth).toPx()
        drawLine(color, Offset(x, centerY), Offset(avatarStart - 4.dp.toPx(), centerY), stroke)
    }
    if (fork.expanded) {
        val x = column(minOf(fork.depth + 1, MAX_FORK_DEPTH) - 1)
        drawLine(color, Offset(x, centerY + avatar / 2 + 4.dp.toPx()), Offset(x, size.height), stroke)
    }
}

private val ForkIndent = 22.dp
private val SessionAvatarSize = 28.dp
internal val SessionTitleInset = 16.dp + SessionAvatarSize + 16.dp

internal data class SessionRowMarks(
    val unread: Boolean,
    val waiting: Boolean,
    val spinning: Boolean,
    val backgroundLabel: String?,
) {
    val unreadBadge: Boolean get() = unread && (waiting || spinning || backgroundLabel != null)
}

internal fun ConversationListIndicator.rowMarks() = SessionRowMarks(
    unread = unread,
    waiting = activity == ConversationRunIndicator.WAITING,
    spinning = activity == ConversationRunIndicator.RUNNING,
    backgroundLabel = activity.backgroundLabel,
)

private val ConversationRunIndicator.backgroundLabel: String?
    get() = when (this) {
        ConversationRunIndicator.BACKGROUND_TASKS -> L10n.text("后台任务正在运行")
        ConversationRunIndicator.SUBAGENTS -> L10n.text("子代理正在运行")
        ConversationRunIndicator.BACKGROUND -> L10n.text("后台仍在运行")
        else -> null
    }
