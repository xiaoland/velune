package app.velune.android

import app.velune.bindings.application.compactTokens

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.Lightbulb
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.MessagePayload
import app.velune.bindings.conversation.ToolState
import app.velune.bindings.conversation.TranscriptBlockRange
import app.velune.bindings.conversation.TranscriptToolEdit
import app.velune.bindings.conversation.TurnOutcome

// 「查看变更」已挂起，见 DESIGN.md「工作状态」。
private const val TOOL_CHANGE_REVIEW_ENABLED = false

@Composable
internal fun WorkGroupHeader(
    work: TranscriptEntry.Work,
    open: Boolean,
    harness: HarnessLabel?,
    running: Boolean,
    toggle: () -> Unit,
    showDetails: () -> Unit,
    showEdit: (String, TranscriptBlockRange) -> Unit,
) {
    val spacing = LocalAppearance.current.spacingScale
    val stepDetail = L10n.transcriptSummary(work.status).takeIf { !open && it.isNotBlank() }
    val outcome = when (work.outcome) {
        TurnOutcome.FAILED -> L10n.text("失败")
        TurnOutcome.CANCELLED -> L10n.text("已停止")
        else -> null
    }
    val toggleLabel = if (open) L10n.text("收起工作过程") else L10n.text("展开工作过程")
    val detailsLabel = L10n.text("本轮执行详情")
    val variant = MaterialTheme.colorScheme.onSurfaceVariant
    val labelStyle = MaterialTheme.typography.labelLarge
    val model = work.settings?.model?.takeIf(String::isNotBlank)?.let(::compactModelName)
        ?: work.settings?.runtimeName(harness)
    val effort = work.settings?.effort?.takeIf(String::isNotBlank)
    val metadata = listOfNotNull(
        listOfNotNull(model, effort).joinToString(" ").takeIf(String::isNotEmpty),
        work.usage?.outputTokens?.let { L10n.text("输出 {value} token", compactTokens(it)) },
        work.durationMs?.takeUnless { work.running }?.let(::duration),
    )
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            Modifier.weight(1f).clip(RoundedCornerShape(8.dp))
                .clickable(onClickLabel = toggleLabel, role = Role.Button, onClick = toggle)
                .heightIn(min = 48.dp).padding(vertical = 4.dp * spacing),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp * spacing),
        ) {
            if (running) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 1.5.dp)
            else Icon(
                if (open) Icons.Filled.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight,
                contentDescription = null, modifier = Modifier.size(18.dp), tint = variant,
            )
            Text(if (running) L10n.text("正在工作") else L10n.text("工作过程"), style = labelStyle, color = variant, maxLines = 1)
            outcome?.let {
                Text(it, style = labelStyle, color = if (work.outcome == TurnOutcome.FAILED) MaterialTheme.colorScheme.error else variant, maxLines = 1)
            }
            if (stepDetail != null) {
                Text(stepDetail, modifier = Modifier.weight(1f), style = labelStyle, color = variant,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            } else if (metadata.isNotEmpty()) {
                BoxWithConstraints(Modifier.weight(1f)) {
                    val style = MaterialTheme.typography.labelMedium
                    val measurer = rememberTextMeasurer()
                    val gap = 9.dp
                    val gapPx = with(LocalDensity.current) { gap.roundToPx() }
                    var available = constraints.maxWidth
                    val fields = metadata.filter { field ->
                        val width = measurer.measure(field, style, maxLines = 1, softWrap = false).size.width
                        (width <= available).also { if (it) available -= width + gapPx }
                    }.ifEmpty { metadata.take(1) }
                    Row(horizontalArrangement = Arrangement.spacedBy(gap), verticalAlignment = Alignment.CenterVertically) {
                        fields.forEach { label -> Text(label, style = style, color = variant, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                    }
                }
            }
        }
        if (TOOL_CHANGE_REVIEW_ENABLED) {
            ChangesMenu(work.groups.flatMap { group -> group.edits.map { group.id to it } }, showEdit)
        }
        if (work.hasDetails) {
            IconButton(onClick = showDetails) {
                Icon(Icons.Outlined.Info, contentDescription = detailsLabel, modifier = Modifier.size(20.dp), tint = variant)
            }
        }
    }
}

@Composable
internal fun ToolGroupHeader(row: TranscriptRow.ToolGroup, toggle: () -> Unit, showEdit: (TranscriptBlockRange) -> Unit) {
    val group = row.group
    val issue = group.failed > 0u || group.declined > 0u || group.waitingApproval > 0u || group.interrupted > 0u
    val colors = MaterialTheme.colorScheme
    Row(Modifier.fillMaxWidth().padding(start = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier.weight(1f).clickable(role = Role.Button, onClick = toggle).heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (row.live) {
                Box(Modifier.size(18.dp), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 1.5.dp, color = colors.onSurfaceVariant)
                }
            } else {
                Icon(if (row.open) Icons.Filled.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight,
                    contentDescription = if (row.open) L10n.text("已展开") else L10n.text("已收起"),
                    modifier = Modifier.size(18.dp), tint = colors.onSurfaceVariant)
                if (issue) Icon(Icons.Outlined.ErrorOutline, null, Modifier.size(16.dp), tint = colors.error)
            }
            Text(L10n.transcriptSummary(group.summary), style = MaterialTheme.typography.labelLarge,
                color = colors.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis,
                modifier = Modifier.transcriptShimmer(row.live))
        }
        if (TOOL_CHANGE_REVIEW_ENABLED) {
            ChangesMenu(group.edits.map { group.id to it }) { _, call -> showEdit(call) }
        }
    }
}

@Composable
private fun ChangesMenu(edits: List<Pair<String, TranscriptToolEdit>>, showEdit: (String, TranscriptBlockRange) -> Unit) {
    if (edits.isEmpty()) return
    var showing by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { showing = true }) { Text(L10n.text("查看变更")) }
        DropdownMenu(expanded = showing, onDismissRequest = { showing = false }) {
            for ((group, edit) in edits) {
                val title = edit.paths.joinToString("\n").ifEmpty { L10n.text("文件修改") }
                DropdownMenuItem(text = { Text(title) }, onClick = {
                    showing = false
                    showEdit(group, edit.call)
                })
            }
        }
    }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun WorkStep(
    row: TranscriptRow.WorkStep,
    expanded: MutableMap<String, Boolean>,
    load: PayloadControl,
    inlineErrors: List<DeliveredBlock.RuntimeFailure>,
    marks: TranscriptFindMarks?,
    attachment: @Composable (DeliveredMessage, Int) -> Unit,
) {
    val blocks = row.blocks
    if (blocks.all { it in inlineErrors }) return
    val spacing = LocalAppearance.current.spacingScale
    Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min).testTag("transcript_work_step").semantics { testTagsAsResourceId = true }) {
        Box(Modifier.padding(start = 8.dp * spacing, end = 12.dp * spacing).width(1.5.dp).fillMaxHeight().background(MaterialTheme.colorScheme.outlineVariant))
        Column(
            Modifier.weight(1f).padding(top = (if (row.first) 4.dp else 6.dp) * spacing),
            verticalArrangement = Arrangement.spacedBy(6.dp * spacing),
        ) {
            val liveReasoning = if (row.live) blocks.indexOfLast { it is DeliveredBlock.Reasoning } else -1
            blocks.forEachIndexed { index, block ->
                if (block !in inlineErrors) WorkBlock(row.message.id, index + row.blockOffset, block, expanded, load, reply = false, marks = marks,
                    live = index == liveReasoning,
                    attachment = { attachment(row.message, index + row.blockOffset) },
                )
            }
        }
    }
}

@Composable
internal fun WorkBlock(
    messageId: String,
    index: Int,
    block: DeliveredBlock,
    expanded: MutableMap<String, Boolean>,
    load: PayloadControl,
    reply: Boolean,
    selectable: Boolean = true,
    marks: TranscriptFindMarks? = null,
    live: Boolean = false,
    attachment: @Composable () -> Unit,
) {
    val key = "$messageId/$index"
    val marking = marks?.inBlock(key)
    val appearance = LocalAppearance.current
    when (block) {
        is DeliveredBlock.Text -> SelectableMessageText(selectable) {
            MessageMarkdown(block.text, baseStyle = if (reply) BaseTypography.bodyLarge else BaseTypography.bodyMedium, marks = marking)
        }
        is DeliveredBlock.Reasoning -> if (block.summary.isNotBlank()) Reasoning(block, expanded[key] == true, marking, load, live, toggle = {
            expanded[key] = expanded[key] != true
            if (expanded[key] == true && block.text is MessagePayload.Deferred && load.connected) load.read()
        })
        is DeliveredBlock.Tool -> ToolStep(block, expanded[key] == true || marking?.active?.source?.requiresOpen == true, marking, load, toggle = {
            expanded[key] = expanded[key] != true
            if (expanded[key] == true && block.output is MessagePayload.Deferred && load.connected) load.read()
        })
        is DeliveredBlock.Notice -> FindMarkedText(
            AnnotatedString(L10n.diagnostic(block.text)), marking, 0, style = BaseTypography.bodySmall.scaled(appearance.messageScale), color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp * appearance.spacingScale),
        )
        is DeliveredBlock.RuntimeFailure -> FindMarkedText(AnnotatedString(L10n.diagnostic(block.detail)), marking, 0, style = BaseTypography.bodySmall.scaled(appearance.messageScale), color = MaterialTheme.colorScheme.error)
        is DeliveredBlock.ContextCompaction -> ContextCompaction(block.text, expanded[key] == true, marking) {
            expanded[key] = expanded[key] != true
        }
        is DeliveredBlock.Image, is DeliveredBlock.File -> attachment()
        is DeliveredBlock.AgentSender -> Text(
            L10n.text("来自 {value}", L10n.text("{0}（{1}）", block.title, block.runtimeName)), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun Reasoning(block: DeliveredBlock.Reasoning, open: Boolean, marks: TranscriptFindMarks?, load: PayloadControl, live: Boolean, toggle: () -> Unit) {
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    Column(Modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).clickable(role = Role.Button, onClickLabel = if (open) L10n.text("收起思考") else L10n.text("展开思考"), onClick = toggle).heightIn(min = 48.dp).padding(vertical = 4.dp * spacing),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (live) CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 1.5.dp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            else Icon(Icons.Outlined.Lightbulb, contentDescription = null, modifier = Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
            FindMarkedText(
                AnnotatedString(block.summary), marks, 0, style = BaseTypography.bodySmall.scaled(appearance.messageScale), color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = if (open) 4 else 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 8.dp * spacing).weight(1f).transcriptShimmer(live),
            )
            Icon(
                if (open) Icons.Filled.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null,
                modifier = Modifier.size(16.dp), tint = MaterialTheme.colorScheme.outline,
            )
        }
        if (open) Payload(block.text, load, italic = true, marks = marks)
    }
}

internal fun contextCompactionParts(text: String): Pair<String, String?> {
    val newline = text.indexOf('\n')
    if (newline < 0) return text to null
    val detail = text.substring(newline + 1).trimStart('\r', '\n')
    if (detail.isBlank()) return text to null
    return text.substring(0, newline).trimEnd('\r') to detail
}

@Composable
private fun ContextCompaction(text: String, open: Boolean, marks: TranscriptFindMarks?, toggle: () -> Unit) {
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    val style = BaseTypography.bodySmall.scaled(appearance.messageScale)
    val (status, detail) = remember(text) { contextCompactionParts(text) }
    if (detail == null) {
        FindMarkedText(
            AnnotatedString(L10n.diagnostic(text)), marks, 0, style = style, color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp * spacing),
        )
    } else Column(Modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).clickable(role = Role.Button, onClick = toggle).heightIn(min = 48.dp).padding(vertical = 4.dp * spacing),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                if (open) Icons.Filled.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = if (open) L10n.text("收起详情") else L10n.text("展开详情"),
                modifier = Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            FindMarkedText(AnnotatedString(L10n.diagnostic(status)), marks, 0, style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 6.dp * spacing).weight(1f))
        }
        if (open) SelectionContainer { MessageMarkdown(detail, baseStyle = BaseTypography.bodySmall, marks = marks, offset = 1) }
    }
}

// Most tool titles are provider names or commands. Translate only the runtime’s own labels.
internal val DeliveredBlock.Tool.displayTitle: String
    get() = when (title) {
        "工具", "工具操作", "命令执行", "文件修改", "工具调用", "任务通知", "工具结果" -> L10n.text(title)
        else -> if (title.startsWith("本地命令：")) L10n.diagnostic(title) else title
    }

@Composable
private fun ToolStep(block: DeliveredBlock.Tool, open: Boolean, marks: TranscriptFindMarks?, load: PayloadControl, toggle: () -> Unit) {
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    Column(Modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).clickable(
                enabled = block.output != null, role = Role.Button,
                onClickLabel = if (open) L10n.text("收起工具输出") else L10n.text("展开工具输出"), onClick = toggle,
            ).heightIn(min = if (block.output != null) 48.dp else 38.dp)
                .padding(vertical = 6.dp * spacing, horizontal = 2.dp * spacing),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            when (block.state) {
                ToolState.PENDING -> Icon(Icons.Outlined.Schedule, contentDescription = L10n.text("等待"), modifier = Modifier.size(16.dp), tint = Tone.Attention.color())
                ToolState.RUNNING -> CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 1.5.dp)
                ToolState.COMPLETED -> Icon(Icons.Outlined.CheckCircle, contentDescription = L10n.text("完成"), modifier = Modifier.size(16.dp), tint = Tone.Positive.color())
                ToolState.FAILED -> Icon(Icons.Outlined.ErrorOutline, contentDescription = L10n.text("失败"), modifier = Modifier.size(16.dp), tint = Tone.Negative.color())
            }
            FindMarkedText(
                AnnotatedString(block.displayTitle), marks, 0, style = BaseTypography.bodySmall.scaled(appearance.codeScale).copy(fontFamily = FontFamily.Monospace),
                color = if (block.state == ToolState.FAILED) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface,
                maxLines = if (open) 6 else 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 8.dp * spacing).weight(1f),
            )
            if (block.output != null) Icon(
                if (open) Icons.Filled.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null,
                modifier = Modifier.size(16.dp), tint = MaterialTheme.colorScheme.outline,
            )
        }
        if (open) block.output?.let { Box(Modifier.padding(vertical = 4.dp * spacing)) { Payload(it, load, italic = false, marks = marks) } }
    }
}

internal class PayloadControl(val request: PayloadRequest?, val connected: Boolean, val read: () -> Unit)

@Composable
private fun Payload(payload: MessagePayload, load: PayloadControl, italic: Boolean, marks: TranscriptFindMarks?) {
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    when (payload) {
        is MessagePayload.Inline -> if (italic) SelectionContainer {
            FindMarkedText(
                AnnotatedString(payload.text), marks, 1, style = BaseTypography.bodySmall.scaled(appearance.messageScale).copy(fontStyle = FontStyle.Italic),
                color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 24.dp * spacing, top = 2.dp * spacing, bottom = 4.dp * spacing),
            )
        } else Output(payload.text, marks)
        is MessagePayload.Deferred -> Row(Modifier.padding(horizontal = 8.dp * spacing).heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            val failure = load.request?.failure
            if (load.request != null && failure == null) {
                CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 1.5.dp)
                Text(L10n.text("正在读取 {value}…", bytes(payload.bytes)), style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            } else {
                if (failure != null) Text(failure, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error)
                TextButton(onClick = load.read, enabled = load.connected) {
                    Text(if (failure != null) L10n.text("重试读取") else L10n.text("读取 {value}", bytes(payload.bytes)))
                }
            }
        }
    }
}

@Composable
private fun Output(text: String, marks: TranscriptFindMarks?) {
    val copy = rememberCopy()
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, shape = RoundedCornerShape(8.dp), modifier = Modifier.fillMaxWidth()) {
        Row {
            SelectionContainer(Modifier.weight(1f)) {
                FindMarkedText(
                    AnnotatedString(text.trimEnd()), marks, 1,
                    style = BaseTypography.bodySmall.scaled(appearance.codeScale).copy(fontFamily = FontFamily.Monospace), softWrap = false,
                    modifier = Modifier.heightIn(max = 360.dp).verticalScroll(rememberScrollState()).horizontalScroll(rememberScrollState())
                        .padding(10.dp * spacing),
                )
            }
            CopyIconButton(BaseTypography.bodySmall.scaled(appearance.codeScale), L10n.text("复制输出")) {
                copy(text)
            }
        }
    }
}

@Composable
internal fun AttachmentLabel(block: DeliveredBlock) {
    when (block) {
        is DeliveredBlock.Image -> Attachment(Icons.Outlined.Image, L10n.text("图片"))
        is DeliveredBlock.File -> Attachment(Icons.AutoMirrored.Outlined.InsertDriveFile, lastPathComponent(block.path))
        else -> Unit
    }
}

@Composable
private fun Attachment(icon: androidx.compose.ui.graphics.vector.ImageVector, label: String) {
    val spacing = LocalAppearance.current.spacingScale
    Surface(color = MaterialTheme.colorScheme.surfaceContainerHighest, shape = RoundedCornerShape(8.dp)) {
        Row(Modifier.padding(horizontal = 10.dp * spacing, vertical = 6.dp * spacing), verticalAlignment = Alignment.CenterVertically) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp))
            Text(label, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 6.dp * spacing))
        }
    }
}

@Composable
internal fun TranscriptWorkStatus(workStatus: String) {
    val spacing = LocalAppearance.current.spacingScale
    Row(verticalAlignment = Alignment.CenterVertically) {
        CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 1.5.dp)
        Text(workStatus, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 8.dp * spacing).transcriptShimmer(true))
    }
}

private fun bytes(count: ULong): String = when {
    count < 1_024uL -> "$count B"
    count < 1_048_576uL -> "${count / 1_024uL} KB"
    else -> "%.1f MB".format(count.toDouble() / 1_048_576.0)
}
