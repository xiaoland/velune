package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.MessagePayload
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.TranscriptBlockRange
import app.velune.bindings.conversation.TranscriptWorkStep
import kotlinx.coroutines.flow.first

internal data class FindSource(
    val row: String,
    val work: String?,
    val block: String,
    val part: Int,
    val text: String,
    val requiresOpen: Boolean = false,
    val group: String? = null,
)

internal data class TranscriptHit(val source: FindSource, val range: IntRange) {
    val position get() = HitPosition(source.row, source.block, source.part, range)
}

internal data class HitPosition(val row: String, val block: String, val part: Int, val range: IntRange)

internal fun List<TranscriptHit>.currentHit(position: HitPosition?): TranscriptHit? =
    position?.let { key -> firstOrNull { it.position == key } } ?: firstOrNull()

internal data class TranscriptFindMarks(val query: String, val active: TranscriptHit?) {
    fun inBlock(key: String) = copy(active = active?.takeIf { it.source.block == key })
}

internal fun findRanges(text: String, query: String): List<IntRange> = buildList {
    if (query.isEmpty()) return@buildList
    var from = 0
    while (from <= text.length - query.length) {
        val start = text.indexOf(query, from, ignoreCase = true)
        if (start < 0) break
        from = start + query.length
        add(start until from)
    }
}

internal fun transcriptFindSources(
    entries: List<TranscriptEntry>,
    markdownParts: (String) -> List<String> = ::markdownFindParts,
): List<FindSource> = buildList {
    fun addMessage(row: String, work: String?, message: DeliveredMessage, offset: Int = 0, group: String? = null) {
        val plain = message.role == MessageRole.USER || message.role == MessageRole.CLIENT
        message.blocks.forEachIndexed { index, block ->
            val key = message.id + "/" + (index + offset)
            fun addPart(part: Int, content: String?, requiresOpen: Boolean = false) {
                if (!content.isNullOrBlank()) add(FindSource(row, work, key, part, content, requiresOpen, group))
            }
            fun payload(value: MessagePayload?) = (value as? MessagePayload.Inline)?.text
            when (block) {
                is DeliveredBlock.Text -> if (plain) addPart(0, block.text) else
                    markdownParts(block.text).forEachIndexed { part, text -> addPart(part, text) }
                is DeliveredBlock.Notice -> if (!plain) addPart(0, L10n.diagnostic(block.text))
                is DeliveredBlock.RuntimeFailure -> if (!plain) addPart(0, L10n.diagnostic(block.detail))
                is DeliveredBlock.Tool -> if (!plain) {
                    addPart(0, block.displayTitle)
                    addPart(1, payload(block.output)?.trimEnd(), requiresOpen = true)
                }
                is DeliveredBlock.Reasoning -> if (!plain && block.summary.isNotBlank()) {
                    addPart(0, block.summary)
                    addPart(1, payload(block.text), requiresOpen = true)
                }
                is DeliveredBlock.ContextCompaction -> if (!plain) {
                    val (status, detail) = contextCompactionParts(block.text)
                    addPart(0, L10n.diagnostic(status))
                    detail?.let { markdownParts(it).forEachIndexed { part, text -> addPart(part + 1, text, true) } }
                }
                else -> Unit
            }
        }
    }
    entries.forEach { entry ->
        when (entry) {
            is TranscriptEntry.Message -> addMessage(entry.key, null, entry.message, entry.blockOffset)
            is TranscriptEntry.Work -> {
                fun addRange(range: TranscriptBlockRange, group: String? = null) {
                    val message = entry.membersById[range.messageId] ?: return
                    val row = TranscriptRow.WorkStep(entry.key, message, false, range)
                    addMessage(row.key, entry.key, message.copy(blocks = row.blocks), row.blockOffset, group)
                }
                if (entry.steps.isEmpty()) entry.members.forEach { message ->
                    addMessage(entry.key + "/step/" + message.id, entry.key, message)
                }
                for (step in entry.steps) when (step) {
                    is TranscriptWorkStep.Blocks -> addRange(step.range)
                    is TranscriptWorkStep.ToolGroup -> step.group.calls.forEach { addRange(it, step.group.id) }
                }
            }
        }
    }
}

internal fun transcriptHits(sources: List<FindSource>, query: String, expandedBlocks: Map<String, Boolean>): List<TranscriptHit> {
    val term = query.trim()
    return sources.flatMap { source ->
        if (!source.requiresOpen || source.group != null || expandedBlocks[source.block] == true) {
            findRanges(source.text, term).map { TranscriptHit(source, it) }
        } else emptyList()
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun TranscriptFindBar(
    query: String,
    status: String,
    hasMatches: Boolean,
    browsing: HistoryPagingState?,
    canLoad: Boolean,
    changeQuery: (String) -> Unit,
    step: (Int) -> Unit,
    close: () -> Unit,
    load: () -> Unit,
    refresh: () -> Unit,
) {
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val window = LocalWindowInfo.current
    LaunchedEffect(Unit) {
        // 菜单退出期间焦点还在弹窗上，过早请求键盘会被忽略。
        snapshotFlow { window.isWindowFocused }.first { it }
        focus.requestFocus()
        keyboard?.show()
    }
    TopAppBar(
        navigationIcon = { IconButton(onClick = close) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("关闭查找")) } },
        title = {
            val colors = MaterialTheme.colorScheme
            val style = MaterialTheme.typography.bodyMedium
            BasicTextField(
                value = query, onValueChange = changeQuery, singleLine = true,
                modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).focusRequester(focus)
                    .semantics { contentDescription = L10n.text("在会话中查找") },
                textStyle = style.copy(color = colors.onSurface),
                cursorBrush = SolidColor(colors.primary),
                decorationBox = { field ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.weight(1f).heightIn(min = 48.dp), contentAlignment = Alignment.CenterStart) {
                            if (query.isEmpty()) Text(L10n.text("在会话中查找"), style = style, color = colors.onSurfaceVariant,
                                modifier = Modifier.clearAndSetSemantics {}, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            field()
                        }
                        if (query.isNotEmpty()) IconButton(onClick = { changeQuery(""); focus.requestFocus() }) {
                            Icon(Icons.Filled.Close, contentDescription = L10n.text("清除查找"))
                        }
                    }
                },
            )
        },
        actions = {
            Text(status,
                style = MaterialTheme.typography.labelMedium, maxLines = 1,
                modifier = Modifier.padding(horizontal = 4.dp).semantics { liveRegion = LiveRegionMode.Polite })
            IconButton(onClick = { step(-1) }, enabled = hasMatches) { Icon(Icons.Filled.KeyboardArrowUp, L10n.text("上一个")) }
            IconButton(onClick = { step(1) }, enabled = hasMatches) { Icon(Icons.Filled.KeyboardArrowDown, L10n.text("下一个")) }
        },
    )
    if (browsing?.hasOlder == true) {
        Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp), horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(browsing.olderFailure ?: L10n.text("只在已加载的内容中查找"), modifier = Modifier.weight(1f),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            TextButton(onClick = if (browsing.requiresRefresh) refresh else load,
                enabled = canLoad && !browsing.loadingOlder,
            ) {
                Text(when {
                    browsing.loadingOlder -> L10n.text("正在加载…")
                    browsing.requiresRefresh -> L10n.text("刷新会话")
                    else -> L10n.text("加载更早")
                })
            }
        }
    }
}

@Composable
internal fun FindMarkedText(
    text: AnnotatedString,
    marks: TranscriptFindMarks?,
    part: Int,
    style: TextStyle,
    modifier: Modifier = Modifier,
    color: Color = Color.Unspecified,
    maxLines: Int = Int.MAX_VALUE,
    softWrap: Boolean = true,
    overflow: TextOverflow = TextOverflow.Clip,
    textAlign: TextAlign? = null,
) {
    if (marks == null) {
        Text(text, modifier, color = color, style = style, maxLines = maxLines,
            softWrap = softWrap, overflow = overflow, textAlign = textAlign)
        return
    }
    val active = marks.active?.takeIf { it.source.part == part }?.range
    val scheme = MaterialTheme.colorScheme
    val ranges = remember(text, marks.query) { findRanges(text.text, marks.query) }
    val showActive = active?.takeIf { it in ranges }
    val annotated = remember(text, ranges, showActive, scheme) {
        if (ranges.isEmpty()) text else buildAnnotatedString {
            append(text)
            ranges.forEach { range ->
                val span = if (range == showActive) SpanStyle(color = scheme.onPrimary, background = scheme.primary)
                else SpanStyle(color = scheme.onTertiaryContainer, background = scheme.tertiaryContainer)
                addStyle(span, range.first, range.last + 1)
            }
        }
    }
    val requester = remember { BringIntoViewRequester() }
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    LaunchedEffect(showActive, layout) {
        val result = layout ?: return@LaunchedEffect
        val start = showActive?.first ?: return@LaunchedEffect
        if (start < result.layoutInput.text.length) requester.bringIntoView(result.getBoundingBox(start))
    }
    Text(annotated, modifier.then(if (showActive != null) Modifier.bringIntoViewRequester(requester) else Modifier),
        color = color, style = style, maxLines = if (showActive != null) Int.MAX_VALUE else maxLines,
        softWrap = softWrap, overflow = overflow, textAlign = textAlign,
        onTextLayout = { if (showActive != null) layout = it },
    )
}
