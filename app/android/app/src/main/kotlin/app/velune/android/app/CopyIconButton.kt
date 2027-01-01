package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.foundation.text.appendInlineContent
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.Placeholder
import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import kotlinx.coroutines.delay

// Material glyphs leave an inset around their strokes. Scale the glyph, not its touch target.
@Composable
internal fun textActionIconSize(style: TextStyle): Dp =
    with(LocalDensity.current) { (style.fontSize.toDp() * 1.125f).coerceIn(13.dp, 30.dp) }

private data class CopyFeedback(val copied: Boolean, val markCopied: () -> Unit)

@Composable
private fun rememberCopyFeedback(): CopyFeedback {
    var copies by remember { mutableIntStateOf(0) }
    val copied = copies > 0
    if (copied) LaunchedEffect(copies) {
        delay(1_500)
        copies = 0
    }
    return CopyFeedback(copied) { copies++ }
}

@Composable
internal fun CopyIconButton(
    style: TextStyle,
    label: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val feedback = rememberCopyFeedback()
    val copied = feedback.copied
    val description = if (copied) L10n.text("已复制") else label
    IconButton(
        onClick = { onClick(); feedback.markCopied() },
        modifier = modifier.semantics { contentDescription = description },
        enabled = enabled,
    ) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Icon(
                if (copied) Icons.Filled.Check else Icons.Outlined.ContentCopy,
                contentDescription = null,
                modifier = Modifier.size(textActionIconSize(style)),
                tint = when {
                    !enabled -> LocalContentColor.current
                    copied -> Tone.Positive.color()
                    else -> MaterialTheme.colorScheme.onSurfaceVariant
                },
            )
        }
    }
}

@Composable
internal fun CopyableValueTarget(
    label: String,
    value: String,
    copy: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable (copied: Boolean) -> Unit,
) {
    val feedback = rememberCopyFeedback()
    val copyLabel = L10n.text("复制")
    Box(
        modifier
            .heightIn(min = 48.dp)
            .clearAndSetSemantics {
                contentDescription = L10n.text("{0}，{1}", label, value)
                if (feedback.copied) stateDescription = L10n.text("已复制")
                onClick(label = copyLabel) {
                    copy()
                    feedback.markCopied()
                    true
                }
            }
            .clickable(role = Role.Button, onClickLabel = copyLabel) {
                copy()
                feedback.markCopied()
            },
        contentAlignment = Alignment.CenterStart,
    ) {
        content(feedback.copied)
    }
}

private const val copyValueInlineIcon = "copyValueInlineIcon"

@Composable
internal fun CopyableValue(
    value: String,
    style: TextStyle,
    copied: Boolean,
    modifier: Modifier = Modifier,
    endAligned: Boolean = true,
) {
    val inlineIcon = if (copied) Icons.Filled.Check else Icons.Outlined.ContentCopy
    val inlineTint = if (copied) Tone.Positive.color() else MaterialTheme.colorScheme.onSurfaceVariant
    val text = buildAnnotatedString {
        appendInlineContent(copyValueInlineIcon, " ")
        append('\u200A')
        append(value)
    }
    val inlineContent = mapOf(
        copyValueInlineIcon to InlineTextContent(
            Placeholder(1.125.em, 1.125.em, PlaceholderVerticalAlign.TextCenter),
        ) {
            Icon(inlineIcon, contentDescription = null, modifier = Modifier.fillMaxSize(), tint = inlineTint)
        },
    )
    Text(
        text,
        modifier,
        style = style,
        textAlign = if (endAligned) TextAlign.End else TextAlign.Start,
        inlineContent = inlineContent,
    )
}
