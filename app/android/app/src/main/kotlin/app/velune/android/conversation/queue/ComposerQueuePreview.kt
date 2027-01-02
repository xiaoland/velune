package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.QueuePause

@Composable
internal fun PendingInputPreview(pending: PendingInput) {
    Surface(shape = MaterialTheme.shapes.medium, color = MaterialTheme.colorScheme.surfaceContainerLow) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 10.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(pending.action.progress, style = MaterialTheme.typography.labelMedium)
            val input = pending.content
            Text(input.text.trim().ifEmpty { L10n.text("{value} 个附件", input.attachments.size.toString()) },
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
        }
    }
}

@Composable
internal fun QueuePreview(
    state: ConversationState,
    actions: QueueDeliveryActions,
    connectionInterrupted: Boolean,
    onClick: () -> Unit,
) {
    val pause = state.queue.pause
    val unknown = state.unconfirmedHead
    val preview = unknown ?: state.queue.messages.first()
    val available = !connectionInterrupted && !state.busy && preview.id !in state.queue.changesInProgress
    val status = state.queuePreviewNotice
    val count = state.queue.messages.size.toString()
    val title = when {
        pause != null -> L10n.text("已暂停（{value}）", count)
        state.queue.messages.all { it.pendingSteer } -> L10n.text("待插入（{value}）", count)
        else -> L10n.text("排队中（{value}）", count)
    }
    Surface(shape = MaterialTheme.shapes.medium, color = MaterialTheme.colorScheme.surfaceContainerLow) {
        Column(Modifier.fillMaxWidth()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Surface(onClick = onClick, modifier = Modifier.weight(1f), color = MaterialTheme.colorScheme.surfaceContainerLow) {
                    Row(
                        Modifier.heightIn(min = 48.dp).padding(horizontal = 10.dp, vertical = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(title, style = MaterialTheme.typography.labelMedium, maxLines = 1)
                        Text(preview.text.trim().ifEmpty { L10n.text("{value} 个附件", preview.attachments.size.toString()) },
                            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                        Icon(Icons.Filled.ExpandMore, contentDescription = L10n.text("查看排队消息"), modifier = Modifier.size(18.dp))
                    }
                }
                if (state.queue.awaitingResume && state.controls.externalController == null) {
                    TextButton(onClick = actions.resumeQueue, enabled = available && state.canResumeQueue) { Text(L10n.text("发送队列")) }
                }
            }
            if (status != null) {
                val error = pause == QueuePause.SEND_FAILED || pause == QueuePause.DELIVERY_UNKNOWN
                Text(status, Modifier.padding(start = 10.dp, end = 10.dp, bottom = if (unknown == null) 8.dp else 0.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (unknown != null) {
                Row(Modifier.align(Alignment.End)) {
                    TextButton(onClick = { actions.resolveQueuedDelivery(unknown, false) },
                        enabled = available && unknown.actions.discardUnknown.enabled) { Text(L10n.text("放弃")) }
                    TextButton(onClick = { actions.resolveQueuedDelivery(unknown, true) },
                        enabled = available && unknown.actions.retryUnknown.enabled) { Text(L10n.text("再次发送")) }
                }
            }
        }
    }
}
