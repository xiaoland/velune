package app.velune.android

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import app.velune.bindings.TranscriptMarkdownPreparation
import app.velune.bindings.prepareTranscriptMarkdown
import org.commonmark.ext.autolink.AutolinkExtension
import org.commonmark.ext.gfm.strikethrough.Strikethrough
import org.commonmark.ext.gfm.strikethrough.StrikethroughExtension
import org.commonmark.ext.gfm.tables.TableBlock
import org.commonmark.ext.gfm.tables.TableCell
import org.commonmark.ext.gfm.tables.TablesExtension
import org.commonmark.node.BlockQuote
import org.commonmark.node.BulletList
import org.commonmark.node.Code
import org.commonmark.node.Document
import org.commonmark.node.Emphasis
import org.commonmark.node.FencedCodeBlock
import org.commonmark.node.HardLineBreak
import org.commonmark.node.Heading
import org.commonmark.node.HtmlBlock
import org.commonmark.node.HtmlInline
import org.commonmark.node.Image
import org.commonmark.node.IndentedCodeBlock
import org.commonmark.node.Link
import org.commonmark.node.ListItem
import org.commonmark.node.Node
import org.commonmark.node.OrderedList
import org.commonmark.node.Paragraph
import org.commonmark.node.SoftLineBreak
import org.commonmark.node.StrongEmphasis
import org.commonmark.node.ThematicBreak
import org.commonmark.parser.Parser

private val parser: Parser = Parser.builder()
    .extensions(listOf(TablesExtension.create(), StrikethroughExtension.create(), AutolinkExtension.create()))
    .build()

internal fun parseTranscriptMarkdown(
    text: String,
    prepare: (String) -> TranscriptMarkdownPreparation? = ::prepareTranscriptMarkdown,
): Document {
    val prepared = prepare(text) ?: return parser.parse(text) as Document
    val document = parser.parse(prepared.source) as Document
    val nodes = ArrayDeque<Node>()
    nodes.add(document)
    while (nodes.isNotEmpty()) {
        val node = nodes.removeLast()
        if (node is org.commonmark.node.Text) {
            node.literal = node.literal.replace(prepared.marker, "")
            if (node.literal.isEmpty()) node.unlink()
        } else {
            nodes.addAll(node.children())
        }
    }
    return document
}

private fun Node.children(): List<Node> = generateSequence(firstChild) { it.next }.toList()

@Composable
fun Markdown(text: String, modifier: Modifier = Modifier, style: TextStyle = MaterialTheme.typography.bodyLarge) {
    MarkdownDocument(text, modifier, style, LocalAppearance.current.uiScale)
}

@Composable
internal fun MessageMarkdown(text: String, baseStyle: TextStyle, marks: TranscriptFindMarks? = null, offset: Int = 0) {
    val scale = LocalAppearance.current.messageScale
    MarkdownDocument(text, Modifier, baseStyle.scaled(scale), scale, marks, offset)
}

@Composable
private fun MarkdownDocument(
    text: String, modifier: Modifier, style: TextStyle, textScale: Float,
    marks: TranscriptFindMarks? = null, offset: Int = 0,
) {
    val document = remember(text) { parseTranscriptMarkdown(text) }
    val findParts = remember(document, offset, marks != null) {
        if (marks == null) emptyMap() else document.findNodes().withIndex().associate { (index, node) -> node to index + offset }
    }
    val marking = marks?.let { MarkdownMarking(it, findParts) }
    val spacing = LocalAppearance.current.spacingScale
    Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp * spacing)) {
        document.children().forEach { MarkdownBlock(it, style, textScale, marking) }
    }
}

@Composable
private fun MarkdownBlock(node: Node, style: TextStyle, textScale: Float, marking: MarkdownMarking?) {
    val colors = MaterialTheme.colorScheme
    val spacing = LocalAppearance.current.spacingScale
    when (node) {
        is Paragraph -> MarkedInline(node, style, textScale, marking)
        is Heading -> {
            val headingStyle = when (node.level) {
                1 -> BaseTypography.titleLarge
                2 -> BaseTypography.titleMedium
                else -> BaseTypography.titleSmall
            }.scaled(textScale).copy(fontWeight = FontWeight.SemiBold)
            MarkedInline(node, headingStyle, textScale, marking, Modifier.padding(top = 4.dp * spacing))
        }
        is BulletList -> ListBlock(node.children(), style, textScale, marking) { "•" }
        is OrderedList -> {
            val start = node.markerStartNumber ?: 1
            ListBlock(node.children(), style, textScale, marking) { index -> "${start + index}." }
        }
        is BlockQuote -> Row(Modifier.height(IntrinsicSize.Min)) {
            Box(Modifier.width(3.dp).fillMaxHeight().background(colors.outlineVariant, RoundedCornerShape(2.dp)))
            Column(Modifier.padding(start = 12.dp * spacing), verticalArrangement = Arrangement.spacedBy(8.dp * spacing)) {
                node.children().forEach { MarkdownBlock(it, style.copy(color = colors.onSurfaceVariant), textScale, marking) }
            }
        }
        is FencedCodeBlock -> CodeBlock(node.literal.trimEnd('\n'), node.info?.substringBefore(' ')?.takeIf { it.isNotBlank() }, marking, node)
        is IndentedCodeBlock -> CodeBlock(node.literal.trimEnd('\n'), null, marking, node)
        is HtmlBlock -> CodeBlock(node.literal.trimEnd('\n'), null, marking, node)
        is ThematicBreak -> HorizontalDivider(Modifier.padding(vertical = 4.dp * spacing))
        is TableBlock -> Table(node, style, textScale, marking)
        else -> node.children().forEach { MarkdownBlock(it, style, textScale, marking) }
    }
}

@Composable
private fun ListBlock(items: List<Node>, style: TextStyle, textScale: Float, marking: MarkdownMarking?, marker: (Int) -> String) {
    val spacing = LocalAppearance.current.spacingScale
    Column(verticalArrangement = Arrangement.spacedBy(4.dp * spacing)) {
        items.filterIsInstance<ListItem>().forEachIndexed { index, item ->
            Row {
                Text(marker(index), style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.widthIn(min = 20.dp).padding(end = 6.dp * spacing))
                Column(verticalArrangement = Arrangement.spacedBy(4.dp * spacing)) {
                    item.children().forEach { MarkdownBlock(it, style, textScale, marking) }
                }
            }
        }
    }
}

@Composable
fun CodeBlock(code: String, language: String?) = CodeBlock(code, language, null, null)

@Composable
private fun CodeBlock(code: String, language: String?, marking: MarkdownMarking?, node: Node?) {
    val copy = rememberCopy()
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    Surface(color = MaterialTheme.colorScheme.surfaceContainerHigh, shape = RoundedCornerShape(10.dp), modifier = Modifier.fillMaxWidth()) {
        Column {
            Row(Modifier.fillMaxWidth().padding(start = 12.dp * spacing), verticalAlignment = Alignment.CenterVertically) {
                Text(language.orEmpty(), style = BaseTypography.labelSmall.scaled(appearance.codeScale), color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                CopyIconButton(BaseTypography.labelSmall.scaled(appearance.codeScale), L10n.text("复制代码")) {
                    copy(code)
                }
            }
            FindMarkedText(
                AnnotatedString(code), marking?.marks, node?.let { marking?.parts?.get(it) } ?: -1, style = BaseTypography.bodySmall.scaled(appearance.codeScale).copy(fontFamily = FontFamily.Monospace), softWrap = false,
                modifier = Modifier.horizontalScroll(rememberScrollState()).padding(start = 12.dp * spacing, end = 12.dp * spacing, bottom = 12.dp * spacing),
            )
        }
    }
}

@Composable
private fun Table(table: TableBlock, style: TextStyle, textScale: Float, marking: MarkdownMarking?) {
    val rows = table.children().flatMap { section -> section.children() }.map { row -> row.children().filterIsInstance<TableCell>() }
    val columns = rows.maxOfOrNull { it.size } ?: return
    val border = MaterialTheme.colorScheme.outlineVariant
    val headerColor = MaterialTheme.colorScheme.surfaceContainerHigh
    val spacing = LocalAppearance.current.spacingScale
    val tableStyle = BaseTypography.bodyMedium.scaled(textScale)
    Box(Modifier.horizontalScroll(rememberScrollState())) {
        Layout(
            content = {
                rows.forEach { row ->
                    repeat(columns) { index ->
                        val cell = row.getOrNull(index)
                        FindMarkedText(
                            cell?.let { inline(it, tableStyle, textScale) } ?: AnnotatedString(""),
                            marking?.marks, cell?.let { marking?.parts?.get(it) } ?: -1,
                            style = tableStyle.copy(fontWeight = if (cell?.isHeader == true) FontWeight.SemiBold else style.fontWeight),
                            modifier = Modifier.background(if (cell?.isHeader == true) headerColor else Color.Transparent)
                                .padding(horizontal = 10.dp * spacing, vertical = 6.dp * spacing),
                        )
                    }
                }
            },
            modifier = Modifier.border(1.dp, border, RoundedCornerShape(6.dp)).clip(RoundedCornerShape(6.dp)),
        ) { measurables, constraints ->
            val max = 240.dp.roundToPx()
            val min = 48.dp.roundToPx()
            val widths = IntArray(columns) { column ->
                (column until measurables.size step columns).maxOf { measurables[it].maxIntrinsicWidth(constraints.maxHeight) }.coerceIn(min, max)
            }
            val placeables = measurables.mapIndexed { index, measurable ->
                val width = widths[index % columns]
                measurable.measure(Constraints.fixedWidth(width))
            }
            val heights = placeables.chunked(columns).map { row -> row.maxOf { it.height } }
            layout(widths.sum(), heights.sum()) {
                var y = 0
                placeables.chunked(columns).forEachIndexed { row, cells ->
                    var x = 0
                    cells.forEachIndexed { column, cell -> cell.place(x, y); x += widths[column] }
                    y += heights[row]
                }
            }
        }
    }
}

private data class MarkdownMarking(val marks: TranscriptFindMarks, val parts: Map<Node, Int>)

@Composable
private fun MarkedInline(node: Node, style: TextStyle, scale: Float, marking: MarkdownMarking?, modifier: Modifier = Modifier) {
    FindMarkedText(inline(node, style, scale), marking?.marks, marking?.parts?.get(node) ?: -1, style, modifier)
}

private fun Node.findNodes(): List<Node> = when (this) {
    is Paragraph, is Heading, is FencedCodeBlock, is IndentedCodeBlock, is HtmlBlock, is TableCell -> listOf(this)
    else -> children().flatMap { it.findNodes() }
}

internal fun markdownFindParts(text: String): List<String> = markdownFindParts(parseTranscriptMarkdown(text))

internal fun markdownFindParts(document: Document): List<String> = document.findNodes().map { node ->
    when (node) {
        is FencedCodeBlock -> node.literal.trimEnd('\n')
        is IndentedCodeBlock -> node.literal.trimEnd('\n')
        is HtmlBlock -> node.literal.trimEnd('\n')
        else -> buildString {
            fun appendNode(child: Node) {
                when (child) {
                    is org.commonmark.node.Text -> append(child.literal)
                    is Code -> append(child.literal)
                    is HtmlInline -> append(child.literal)
                    is SoftLineBreak, is HardLineBreak -> append('\n')
                    else -> child.children().forEach(::appendNode)
                }
            }
            node.children().forEach(::appendNode)
        }
    }
}

@Composable
private fun inline(node: Node, style: TextStyle, textScale: Float): AnnotatedString {
    val ratio = 0.9f * LocalAppearance.current.codeScale / textScale
    val fontSize = if (style.fontSize.isSp) (style.fontSize.value * ratio).sp else ratio.em
    val code = SpanStyle(fontFamily = FontFamily.Monospace, fontSize = fontSize, background = MaterialTheme.colorScheme.surfaceContainerHigh)
    val link = TextLinkStyles(SpanStyle(color = MaterialTheme.colorScheme.primary, textDecoration = TextDecoration.Underline))
    return remember(node, code, link) {
        buildAnnotatedString {
            fun append(node: Node) {
                when (node) {
                    is org.commonmark.node.Text -> append(node.literal)
                    is Code -> withStyle(code) { append(node.literal) }
                    is Emphasis -> withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { node.children().forEach(::append) }
                    is StrongEmphasis -> withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) { node.children().forEach(::append) }
                    is Strikethrough -> withStyle(SpanStyle(textDecoration = TextDecoration.LineThrough)) { node.children().forEach(::append) }
                    is Link -> withLink(LinkAnnotation.Url(node.destination, link)) { node.children().forEach(::append) }
                    is Image -> node.children().forEach(::append)
                    is SoftLineBreak, is HardLineBreak -> append('\n')
                    is HtmlInline -> withStyle(code.copy(background = Color.Unspecified)) { append(node.literal) }
                    else -> node.children().forEach(::append)
                }
            }
            node.children().forEach(::append)
        }
    }
}
