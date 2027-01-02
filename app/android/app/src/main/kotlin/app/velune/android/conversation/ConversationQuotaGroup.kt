package app.velune.android

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.sp
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.QuotaFreshness
import app.velune.bindings.application.QuotaGroupDisplay
import app.velune.bindings.application.QuotaLimit
import app.velune.bindings.application.QuotaTimeStyle
import app.velune.bindings.application.QuotaTimedText
import app.velune.bindings.application.QuotaTone
import app.velune.bindings.application.QuotaWindowDisplay
import app.velune.bindings.application.QuotaWindowObservation
import app.velune.bindings.application.UsageDisplay
import app.velune.bindings.projectQuotaGroup

/** What every client shows for these windows: the core owns the wording, order and risk. */
internal fun quotaGroup(
    windows: List<QuotaWindowObservation>,
    limits: List<QuotaLimit>,
    freshness: QuotaFreshness,
    recorded: Boolean,
    display: UsageDisplay,
    now: Long = System.currentTimeMillis(),
): QuotaGroupDisplay = projectQuotaGroup(windows, limits, freshness, recorded, display, now, true)

private val columnPeriod = 10
private val columnTrackMinimum = 8
private val columnGap = 0.75f

/**
 * One account's windows on a shared grid: period, track and reading each have a column of their own,
 * and the whole group decides whether it is wide enough for three columns. A reading's text never
 * takes width from a track.
 */
@Composable
internal fun QuotaGroup(group: QuotaGroupDisplay, modifier: Modifier = Modifier) {
    val style = MaterialTheme.typography.bodyMedium.copy(fontFeatureSettings = "tnum")
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val widest = L10n.text(group.widestValue)
    val valueWidth = remember(widest, style, density) {
        with(density) { measurer.measure(widest, style, maxLines = 1).size.width.toDp() } + 2.dp
    }
    val em: Dp = with(density) { (if (style.fontSize.isSp) style.fontSize else 14.sp).toDp() }
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val wide = maxWidth >= em * (columnPeriod + columnTrackMinimum + 2 * columnGap) + valueWidth
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(L10n.text(group.directionLabel), style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.End,
                modifier = Modifier.fillMaxWidth())
            group.windows.forEach { QuotaWindowRow(it, style, wide, em, valueWidth) }
        }
    }
}

@Composable
private fun QuotaWindowRow(window: QuotaWindowDisplay, style: TextStyle, wide: Boolean, em: Dp, valueWidth: Dp) {
    val colors = MaterialTheme.colorScheme
    val period = L10n.text(window.period)
    val reading = L10n.text(window.compactValue)
    val tint = when (window.readingTone) {
        QuotaTone.NORMAL -> colors.primary
        QuotaTone.NEAR -> Tone.Attention.color()
        QuotaTone.LIMIT -> colors.error
        QuotaTone.MUTED -> colors.outline
    }
    val statusTint = when (window.tone) {
        QuotaTone.NORMAL -> colors.primary
        QuotaTone.NEAR -> Tone.Attention.color()
        QuotaTone.LIMIT -> colors.error
        QuotaTone.MUTED -> colors.outline
    }
    val textColor = if (window.readingTone == QuotaTone.MUTED) colors.onSurfaceVariant else colors.onSurface
    val gap = em * columnGap
    val track = @Composable { modifier: Modifier ->
        val emptyRisk = window.fill == 0.0 && window.readingTone == QuotaTone.LIMIT
        val emphasis = if (emptyRisk) Modifier.border(1.dp, tint, RoundedCornerShape(percent = 50)) else Modifier
        val marker = window.timeProgress?.marker
        val layoutDirection = LocalLayoutDirection.current
        LinearProgressIndicator(
            progress = { window.fill.toFloat() },
            modifier = modifier.then(emphasis).drawWithContent {
                drawContent()
                marker?.let {
                    val fraction = (if (layoutDirection == LayoutDirection.Rtl) 1.0 - it else it).coerceIn(0.0, 1.0)
                    val center = size.width * fraction.toFloat()
                    val middle = size.height / 2
                    drawRoundRect(
                        color = colors.surface,
                        topLeft = Offset(center - 2.dp.toPx(), middle - 5.dp.toPx()),
                        size = Size(4.dp.toPx(), 10.dp.toPx()),
                        cornerRadius = CornerRadius(2.dp.toPx(), 2.dp.toPx()),
                    )
                    drawRoundRect(
                        color = colors.onSurface,
                        topLeft = Offset(center - 1.dp.toPx(), middle - 5.dp.toPx()),
                        size = Size(2.dp.toPx(), 10.dp.toPx()),
                        cornerRadius = CornerRadius(1.dp.toPx(), 1.dp.toPx()),
                    )
                }
            },
            color = tint,
        )
    }
    val title = @Composable {
        Column {
            Text(period, style = style, color = textColor)
            window.models?.let {
                Text(L10n.text(it), style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
            }
        }
    }
    val notes = buildList {
        window.status?.let { add(L10n.text(it)) }
        window.reset?.let { add(quotaTime(it)) }
        window.notes.forEach { add(quotaTime(it)) }
    }.joinToString(L10n.text("，"))
    val hidden = window.hiddenDetails.map(::quotaTime)
    val timeText = window.timeProgress?.let { L10n.text(it.text) }
    val spokenReading = L10n.text(window.value)
    val accessibility = buildList {
        add(period)
        window.models?.let { add(L10n.text(it)) }
        add(spokenReading)
        timeText?.let(::add)
        if (notes.isNotBlank()) add(notes)
        addAll(hidden)
    }.joinToString(L10n.text("，"))
    Column(
        Modifier.fillMaxWidth().semantics(mergeDescendants = true) { contentDescription = accessibility },
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (wide) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.width(em * columnPeriod)) { title() }
                Spacer(Modifier.width(gap))
                track(Modifier.weight(1f))
                Spacer(Modifier.width(gap))
                Text(reading, style = style, color = if (window.readingTone == QuotaTone.MUTED) textColor else tint.takeIf {
                    window.readingTone != QuotaTone.NORMAL
                } ?: textColor, textAlign = TextAlign.End, modifier = Modifier.width(valueWidth))
            }
        } else {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
                Column(Modifier.weight(1f)) { title() }
                Text(reading, style = style, color = if (window.readingTone == QuotaTone.MUTED || window.readingTone == QuotaTone.NORMAL) textColor
                    else tint, textAlign = TextAlign.End, modifier = Modifier.width(valueWidth))
            }
            track(Modifier.fillMaxWidth())
        }
        val detailPadding = Modifier.padding(start = if (wide) em * (columnPeriod + columnGap) else 0.dp)
        timeText?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant, modifier = detailPadding)
        }
        if (notes.isNotBlank()) {
            Text(notes, style = MaterialTheme.typography.bodySmall,
                color = if (window.tone == QuotaTone.NEAR || window.tone == QuotaTone.LIMIT) statusTint else colors.onSurfaceVariant,
                modifier = detailPadding)
        }
    }
}

internal fun quotaTime(value: QuotaTimedText): String {
    val at = value.atMs ?: return L10n.text(value.text)
    val formatted = when (value.style) {
        QuotaTimeStyle.DATE_TIME -> formatMessageTime(at)
        QuotaTimeStyle.RELATIVE -> relativeTime(at)
    }
    return L10n.text(LocalizedText(value.text.template, listOf(formatted)))
}
