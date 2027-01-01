package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import android.os.SystemClock
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import app.velune.bindings.application.UsageDisplay
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.onStart

internal data class ConversationQuotaView(
    val result: ConversationQuotaResult,
    val loading: Boolean,
    val refresh: () -> Unit,
    val refreshing: Boolean = false,
    val completed: Boolean = false,
) {
    fun status(connection: ConversationConnection): String? = when {
        connection.interrupted -> connection.summary ?: L10n.text("正在重新连接")
        loading -> L10n.text("正在读取额度…")
        result.failure != null -> result.failure
        result.entries?.isEmpty() == true -> L10n.text("执行端未提供此目标的账户与额度。")
        else -> null
    }
}

@Composable
internal fun observeConversationQuota(
    source: ConversationQuotaSource,
    cache: MutableState<ConversationQuotaResult>,
    disconnected: Boolean,
): ConversationQuotaView {
    val refreshes = remember(source.key) { MutableStateFlow(0L) }
    var loading by remember(source.key, disconnected) { mutableStateOf(!disconnected && cache.value.entries == null) }
    var refreshing by remember(source.key, disconnected) { mutableStateOf(false) }
    var completed by remember(source.key, disconnected) { mutableStateOf(false) }
    LaunchedEffect(completed) {
        if (completed) {
            delay(1200)
            completed = false
        }
    }
    LaunchedEffect(source, disconnected) {
        if (disconnected) return@LaunchedEffect
        var lastRefresh = refreshes.value
        combine(refreshes, source.changes.onStart { emit(emptyMap()) }) { refresh, _ -> refresh }.collect { refresh ->
            loading = true
            val manual = refresh != lastRefresh
            val started = SystemClock.elapsedRealtime()
            var succeeded = false
            try {
                lastRefresh = refresh
                val entries = source.read(manual).filter { it.showsAccountQuota() }
                cache.value = ConversationQuotaResult(entries = entries)
                succeeded = true
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                cache.value = cache.value.copy(failure = error.describe())
            } finally {
                if (manual) {
                    val remaining = actionFeedbackRemaining(started, SystemClock.elapsedRealtime())
                    if (remaining > 0) delay(remaining)
                    refreshing = false
                    if (succeeded) completed = true
                }
                loading = false
            }
        }
    }
    val refresh = {
        if (!refreshing) {
            refreshing = true
            completed = false
            refreshes.value++
        }
    }
    return ConversationQuotaView(cache.value, loading, refresh, refreshing = refreshing, completed = completed)
}

internal fun LazyListScope.accountQuotaItems(view: ConversationQuotaView, connection: ConversationConnection, display: UsageDisplay) {
    val state = view.result
    item(key = "provider quota") {
        AccountQuotaHeader(view, connection)
    }
    val isLastReading = connection.interrupted || state.failure != null
    state.entries.orEmpty().forEach { account ->
        item(key = "quota/${account.id}") {
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
                val status = account.quotaStatus(isLastReading)
                Text(account.name, style = MaterialTheme.typography.titleSmall,
                    modifier = Modifier.semantics {
                        heading()
                        contentDescription = L10n.text("{0}，{1}", account.name, status.detail)
                    })
                val inline = status.inline?.let { L10n.text("{0}，{1}", status.source, it) } ?: status.source
                Text(inline, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (account.observation.available == false) Text(
                    L10n.text("额度观测显示受限；额外额度尚未完整查询，实际可用性以服务商响应为准。"),
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        val group = account.quotaGroup(isLastReading, display)
        if (group.windows.isNotEmpty()) item(key = "quota/${account.id}/windows") {
            QuotaGroup(group, Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
        }
        val lines = account.quotaLines(isLastReading = isLastReading)
        itemsIndexed(lines, key = { index, _ -> "quota/${account.id}/$index" }) { _, line ->
            ConversationQuotaLine(line)
        }
    }
}

@Composable
private fun AccountQuotaHeader(view: ConversationQuotaView, connection: ConversationConnection) {
    val status = view.status(connection)
    val hasReadings = !view.result.entries.isNullOrEmpty()
    val failure = view.result.failure?.takeUnless { view.loading || connection.interrupted }
    var shownFailure by remember { mutableStateOf<String?>(null) }
    val announcement = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(L10n.text("额度与余额"), style = MaterialTheme.typography.titleSmall,
                    modifier = Modifier.semantics { heading() })
                if (hasReadings) {
                    val details = if (failure != null) Modifier.clickable(role = Role.Button,
                        onClickLabel = L10n.text("错误详情"), onClick = { shownFailure = failure }) else Modifier
                    Text(if (failure != null) L10n.text("显示上次读到的额度。") else status.orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        color = if (failure != null) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = details.then(announcement))
                }
            }
            TextButton(onClick = view.refresh, enabled = !view.refreshing && !connection.interrupted) {
                when {
                    view.refreshing -> CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
                    view.completed -> Text(L10n.text("已刷新"))
                    else -> Text(L10n.text("刷新额度"))
                }
            }
        }
        if (!hasReadings && status != null) Text(status, style = MaterialTheme.typography.bodySmall, modifier = announcement)
    }
    shownFailure?.let { message -> FailureDetailsDialog(message) { shownFailure = null } }
}

@Composable
internal fun ConversationQuotaLine(line: QuotaLine) {
    ListItem(
        headlineContent = { Text(line.value) },
        overlineContent = { Text(line.label) },
        supportingContent = line.detail?.let { { Text(it) } },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
    )
}
