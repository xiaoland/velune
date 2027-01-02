package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage

@Composable
internal fun UserMessage(
    message: DeliveredMessage,
    maxWidth: Dp,
    marks: TranscriptFindMarks?,
    onEdit: (DeliveredMessage) -> Unit,
    attachment: @Composable (Int) -> Unit,
) {
    val copy = rememberCopy()
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End) {
        UserBubble(message.blocks, maxWidth, messageId = message.id, marks = marks, attachment = attachment)
        Row(verticalAlignment = Alignment.CenterVertically) {
            message.timestampUnixMs?.let { time ->
                Text(
                    formatMessageTime(time),
                    modifier = Modifier.weight(1f, fill = false).padding(end = 8.dp * LocalAppearance.current.spacingScale),
                    style = MaterialTheme.typography.labelSmall, textAlign = TextAlign.End,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            MessageActionButton(Icons.Outlined.Edit, L10n.text("编辑消息")) { onEdit(message) }
            if (message.blocks.any { it is DeliveredBlock.Text && it.text.isNotBlank() }) {
                MessageCopyButton(L10n.text("复制消息")) { copy(message.editableText()) }
            }
        }
    }
}

@Composable
internal fun UserBubble(
    blocks: List<DeliveredBlock>,
    maxWidth: Dp,
    pending: Boolean = false,
    unconfirmed: Boolean = false,
    messageId: String? = null,
    marks: TranscriptFindMarks? = null,
    attachment: @Composable (Int) -> Unit = { index -> AttachmentLabel(blocks[index]) },
) {
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    Column(horizontalAlignment = Alignment.End) {
        Surface(
            color = MaterialTheme.colorScheme.secondaryContainer, contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
            shape = RoundedCornerShape(topStart = 18.dp, topEnd = 18.dp, bottomStart = 18.dp, bottomEnd = 4.dp),
            modifier = Modifier.widthIn(max = maxWidth).alpha(if (pending && !unconfirmed) 0.6f else 1f),
        ) {
            SelectionContainer {
                Column(
                    Modifier.padding(horizontal = 14.dp * spacing, vertical = 10.dp * spacing),
                    verticalArrangement = Arrangement.spacedBy(6.dp * spacing),
                ) {
                    blocks.forEachIndexed { index, block ->
                        when (block) {
                            is DeliveredBlock.Text -> FindMarkedText(
                                AnnotatedString(block.text), marks?.inBlock("$messageId/$index"), 0,
                                BaseTypography.bodyLarge.scaled(appearance.messageScale),
                            )
                            is DeliveredBlock.Image, is DeliveredBlock.File -> DisableSelection { attachment(index) }
                            else -> {}
                        }
                    }
                }
            }
        }
        // Reserve the same row as the timestamp and actions, even if the receipt
        // precedes the server's copy of the message.
        if (messageId == null) {
            Box(Modifier.heightIn(min = MessageActionHeight).padding(end = 4.dp * spacing), contentAlignment = Alignment.CenterEnd) {
                Text(
                    when {
                        unconfirmed -> L10n.text("未确认是否送达，原文已保留")
                        pending -> L10n.text("发送中…")
                        else -> L10n.text("已接纳，等待同步")
                    },
                    style = MaterialTheme.typography.labelSmall,
                    color = if (unconfirmed) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}
