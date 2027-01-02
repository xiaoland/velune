package app.velune.android

import android.content.ClipData
import android.content.ClipboardManager
import android.os.PersistableBundle
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.remote.OutboxItem
import app.velune.bindings.remote.OutboxKind
import app.velune.bindings.remote.OutboxPhase
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal val OutboxItem.label: String get() = when (kind) {
    OutboxKind.SEND -> L10n.text("发送消息")
    OutboxKind.QUEUE -> L10n.text("排队消息")
    OutboxKind.STOP -> L10n.text("停止本轮")
}

internal val OutboxItem.statusText: String get() = when (phase) {
    OutboxPhase.WAITING -> L10n.text("等待连接或前序操作")
    OutboxPhase.DELIVERING -> L10n.text("正在执行")
    OutboxPhase.RETRYING -> L10n.text("等待重试（已尝试 {0}/{1} 次）", attempts, maxAttempts)
    OutboxPhase.REJECTED -> L10n.text("未执行")
    OutboxPhase.UNCERTAIN -> L10n.text("结果未知，请核对会话")
}

@Composable
internal fun ConversationOutbox(hub: DeviceHub, peer: String, conversationId: String?) {
    val state by hub.state.collectAsState()
    var open by remember { mutableStateOf(false) }
    if (open) OutboxSheet(hub) { open = false }
    val items = state?.outbox.orEmpty().filter { it.peerId == peer && it.conversationId == conversationId }
    if (items.isEmpty()) return
    val attention = items.any { it.needsAttention }
    TextButton(onClick = { open = true }, modifier = Modifier.fillMaxWidth()) {
        Text(L10n.text("待执行操作（{value}）", items.size))
        Spacer(Modifier.width(8.dp))
        Text(if (attention) L10n.text("需要处理") else items.first().statusText,
            style = MaterialTheme.typography.bodySmall,
            color = if (attention) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun OutboxSheet(hub: DeviceHub, dismiss: () -> Unit) {
    val state by hub.state.collectAsState()
    val entries = state?.outbox.orEmpty()
    val scope = rememberCoroutineScope()
    var error by remember { mutableStateOf<String?>(null) }
    var removing by remember { mutableStateOf<OutboxItem?>(null) }
    val context = LocalContext.current
    fun perform(action: suspend () -> Unit) {
        error = null
        scope.launch {
            try { action() }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (failure: Exception) { error = failure.describe() }
        }
    }
    ModalBottomSheet(onDismissRequest = dismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 20.dp)) {
            Text(L10n.text("待执行操作"), style = MaterialTheme.typography.titleLarge)
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            if (entries.isEmpty()) {
                Text(L10n.text("没有待执行的操作"), Modifier.padding(vertical = 32.dp),
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            LazyColumn(Modifier.weight(1f, fill = false), contentPadding = PaddingValues(vertical = 12.dp)) {
                items(entries, key = { it.id }) { item ->
                    val device = state?.contacts?.firstOrNull { it.peerId == item.peerId }?.name ?: item.peerId.take(8)
                    val title = item.title.ifBlank { item.conversationId }
                    Column(Modifier.fillMaxWidth().padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("$device  /  $title", maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Text(item.label, style = MaterialTheme.typography.titleMedium)
                        if (item.preview.isNotEmpty()) Text(item.preview, maxLines = 3, overflow = TextOverflow.Ellipsis)
                        item.detail?.let { Text(L10n.diagnostic(it), style = MaterialTheme.typography.bodySmall) }
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(item.statusText, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall,
                                color = if (item.needsAttention) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary)
                            if (item.preview.isNotEmpty()) {
                                CopyIconButton(MaterialTheme.typography.bodyMedium, L10n.text("复制"), Modifier.size(48.dp)) {
                                    perform {
                                        val text = hub.perform { it.outboxText(item.id) }
                                        val clip = ClipData.newPlainText(item.label, text)
                                        clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
                                        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
                                    }
                                }
                            }
                            if (item.canCancel || item.needsAttention) {
                                TextButton(onClick = { removing = item }) {
                                    Text(if (item.canCancel) L10n.text("取消") else L10n.text("移除"))
                                }
                            }
                        }
                    }
                    HorizontalDivider()
                }
            }
        }
    }
    removing?.let { item ->
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text(if (item.canCancel) L10n.text("取消这项操作？") else L10n.text("移除这条记录？")) },
            text = { Text(item.preview.ifEmpty { item.label }, maxLines = 4, overflow = TextOverflow.Ellipsis) },
            confirmButton = {
                TextButton(onClick = {
                    removing = null
                    perform { hub.perform { it.removeOutboxItem(item.id) } }
                }) { Text(if (item.canCancel) L10n.text("取消操作") else L10n.text("移除")) }
            },
            dismissButton = { TextButton(onClick = { removing = null }) { Text(L10n.text("保留")) } },
        )
    }
}
