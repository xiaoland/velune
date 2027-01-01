package app.velune.android

import android.net.Uri
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.CallSplit
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.MessageRole

internal data class MessageControls(
    val timestamp: Long?,
    val copyText: String?,
    val forkUserId: String?,
    val detailsKey: String?,
    val execution: String?,
)

internal fun TranscriptRow.Message.controls(state: ConversationState): MessageControls? {
    val message = value.message
    if (!value.isAssistantReply || !message.completed) return null
    return MessageControls(
        timestamp = message.timestampUnixMs,
        copyText = message.copyableText().takeIf(String::isNotEmpty),
        forkUserId = value.forkUserMessageId.takeIf { state.transcript.canFork },
        detailsKey = detailsKey,
        execution = execution,
    ).takeIf { it.timestamp != null || it.copyText != null || it.forkUserId != null || it.detailsKey != null }
}

@Composable
private fun Modifier.messageActionsTarget(open: () -> Unit): Modifier {
    val currentOpen by rememberUpdatedState(open)
    val haptics = LocalHapticFeedback.current
    return pointerInput(haptics) {
        detectTapGestures(onLongPress = {
            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
            currentOpen()
        })
    }.semantics(mergeDescendants = true) {
        testTagsAsResourceId = true
        onLongClick(label = L10n.text("消息操作")) {
            currentOpen()
            true
        }
    }.testTag("transcript_message_actions")
}

@Composable
internal fun TranscriptFileLinks(message: DeliveredMessage, openFile: (DeliveredMessage, String) -> Unit, content: @Composable () -> Unit) {
    val external = LocalUriHandler.current
    val links = object : UriHandler {
        override fun openUri(uri: String) {
            when (Uri.parse(uri).scheme?.lowercase()) {
                "http", "https", "mailto", "tel", "cohub", "agents" -> external.openUri(uri)
                else -> openFile(message, uri)
            }
        }
    }
    CompositionLocalProvider(LocalUriHandler provides links, content = content)
}

@Composable
internal fun MessageView(
    message: DeliveredMessage,
    blockOffset: Int,
    bubbleWidth: Dp,
    expanded: MutableMap<String, Boolean>,
    load: PayloadControl,
    marks: TranscriptFindMarks?,
    attachment: @Composable (DeliveredMessage, Int) -> Unit,
    onEdit: (DeliveredMessage) -> Unit,
    inline: MessageControls?,
    onOpenActions: (() -> Unit)?,
    onFork: (String) -> Unit,
    onDetails: (String) -> Unit,
) {
    val spacing = LocalAppearance.current.spacingScale
    when (message.role) {
        MessageRole.USER, MessageRole.CLIENT -> UserMessage(message, bubbleWidth, marks, onEdit) { index -> attachment(message, index) }
        MessageRole.ASSISTANT -> {
            val target = if (onOpenActions == null) Modifier else Modifier.messageActionsTarget(onOpenActions)
            Column(target.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp * spacing)) {
                message.blocks.forEachIndexed { index, block ->
                    WorkBlock(message.id, index + blockOffset, block, expanded, load, reply = true,
                        selectable = onOpenActions == null, marks = marks, attachment = { attachment(message, index) },
                    )
                }
                inline?.let { MessageMetaRow(it, onFork, onDetails) }
            }
        }
        MessageRole.TOOL, MessageRole.SYSTEM -> Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp * spacing)) {
            message.blocks.forEachIndexed { index, block ->
                WorkBlock(message.id, index + blockOffset, block, expanded, load, reply = false, marks = marks, attachment = { attachment(message, index) })
            }
        }
    }
}

internal val MessageActionHeight = 40.dp

@Composable
private fun Modifier.messageActionBounds(): Modifier {
    // Keep adjacent buttons in separate cells. Compose expands small touch targets at hit testing.
    val pitch = (32.dp * LocalAppearance.current.spacingScale).coerceIn(28.dp, 32.dp)
    return size(width = pitch, height = MessageActionHeight)
}

@Composable
internal fun MessageActionButton(icon: ImageVector, label: String, onClick: () -> Unit) {
    IconButton(onClick = onClick, modifier = Modifier.messageActionBounds()) {
        Icon(
            icon, label, Modifier.size(textActionIconSize(MaterialTheme.typography.labelSmall)),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
internal fun MessageCopyButton(label: String = L10n.text("复制"), onClick: () -> Unit) {
    CopyIconButton(MaterialTheme.typography.labelSmall, label, modifier = Modifier.messageActionBounds(), onClick = onClick)
}

@Composable
private fun MessageMetaRow(
    actions: MessageControls,
    onFork: (String) -> Unit,
    onDetails: (String) -> Unit,
) {
    val copy = rememberCopy()
    val spacing = LocalAppearance.current.spacingScale
    val time = actions.timestamp?.let(::formatMessageTime)
    Row(
        Modifier.fillMaxWidth().padding(top = 2.dp * spacing),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (time != null || actions.execution != null) {
            Row(Modifier.weight(1f, fill = false).padding(end = 8.dp * spacing), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (time != null) Text(time, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                actions.execution?.let {
                    Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        actions.copyText?.let { MessageCopyButton { copy(it) } }
        actions.forkUserId?.let { id ->
            MessageActionButton(Icons.AutoMirrored.Outlined.CallSplit, L10n.text("分叉会话")) { onFork(id) }
        }
        actions.detailsKey?.let { key ->
            MessageActionButton(Icons.Outlined.Info, L10n.text("本轮执行详情")) { onDetails(key) }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MessageActionSheet(
    actions: MessageControls,
    preview: String,
    onDismiss: () -> Unit,
    onCopy: (String) -> Unit,
    onFork: (String) -> Unit,
    onDetails: (String) -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
            Row(
                Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp, top = 8.dp, bottom = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(preview, modifier = Modifier.semantics { heading() },
                        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                    actions.timestamp?.let {
                        Text(formatMessageTime(it), style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                actions.copyText?.let { text ->
                    CopyIconButton(MaterialTheme.typography.bodyMedium, L10n.text("复制消息")) {
                        onCopy(text)
                        onDismiss()
                    }
                }
            }
            actions.execution?.let {
                Text(it, Modifier.padding(horizontal = 24.dp), style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            actions.forkUserId?.let { id ->
                MessageActionItem(L10n.text("分叉会话"), Icons.AutoMirrored.Outlined.CallSplit) {
                    onDismiss()
                    onFork(id)
                }
            }
            actions.detailsKey?.let { key ->
                MessageActionItem(L10n.text("本轮执行详情"), Icons.Outlined.Info) {
                    onDismiss()
                    onDetails(key)
                }
            }
        }
    }
}

@Composable
private fun MessageActionItem(label: String, icon: ImageVector, action: () -> Unit) {
    ListItem(
        headlineContent = { Text(label) },
        leadingContent = { Icon(icon, contentDescription = null) },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = Modifier.clickable(role = Role.Button, onClick = action),
    )
}

@Composable
internal fun SelectableMessageText(selectable: Boolean, content: @Composable () -> Unit) {
    if (selectable) SelectionContainer(content = content) else content()
}
