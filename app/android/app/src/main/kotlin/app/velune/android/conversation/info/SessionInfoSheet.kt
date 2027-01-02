package app.velune.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.PersistableBundle
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.SessionInfo
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow

/** The one session info view, opened from a row's long-press sheet and from the conversation page menu. */
@Composable
internal fun SessionInfoPage(
    title: String?,
    available: Boolean,
    changes: Flow<Unit>,
    read: suspend () -> SessionInfo?,
    back: (() -> Unit)? = null,
    previous: () -> SessionInfo? = { null },
) {
    val context = LocalContext.current
    val latestRead by rememberUpdatedState(read)
    val retries = remember(changes, available) { MutableStateFlow(0) }
    val initial = remember(changes, available) {
        SessionInfoPanel(if (available) previous()?.render().orEmpty() else emptyList())
    }
    var panel by remember(changes, available) { mutableStateOf(initial) }
    var checking by remember(changes, available) { mutableStateOf(initial.sections.isNotEmpty()) }
    LaunchedEffect(changes, available) {
        if (!available) return@LaunchedEffect
        observeSessionInfo(changes, retries, { latestRead() }, initial) {
            panel = it
            checking = false
        }
    }
    ReportLoadFrame("session_info_frame", panel.sections.isNotEmpty())
    SheetPageTitle(L10n.text("会话信息"), back) {
        if (checking) Text(L10n.text("正在更新…"), style = MaterialTheme.typography.bodySmall)
    }
    LazyColumn(Modifier.navigationBarsPadding(), contentPadding = PaddingValues(start = 8.dp, end = 8.dp, bottom = 16.dp)) {
        if (!title.isNullOrBlank()) item(key = "session-title") {
            Text(title, style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 8.dp))
        }
        if (!available) item(key = "missing") {
            Text(
                L10n.text("此会话不在当前列表中，暂时无法读取会话信息"), style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            )
        }
        if (available && (panel.failed || panel.sections.isEmpty())) item(key = "status") {
            Row(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                val status = when {
                    !panel.failed -> L10n.text("正在加载…")
                    panel.sections.isEmpty() -> L10n.text("读取失败。")
                    else -> L10n.text("读取失败，保留上次结果。")
                }
                Text(status, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                if (panel.failed) TextButton(onClick = { retries.value++ }) { Text(L10n.text("重试")) }
            }
        }
        panel.sections.forEach { section ->
            item(key = "section " + section.id) {
                Text(
                    section.title, style = MaterialTheme.typography.titleSmall,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp).semantics { heading() },
                )
            }
            section.rows.forEach { row ->
                item(key = row.id) { SessionInfoRowItem(row) { copyInfoValue(context, row) } }
            }
        }
    }
}

@Composable
private fun SessionInfoRowItem(row: SessionInfoRowModel, copy: () -> Unit) {
    var value by remember(row.cache) { mutableStateOf(row.value) }
    LaunchedEffect(row.cache) {
        val cache = row.cache ?: return@LaunchedEffect
        while (true) {
            value = cache.countdown()
            if (cache.expiresAtUnixMs <= System.currentTimeMillis()) break
            delay(1000)
        }
    }
    if (row.copyText == null) {
        ListItem(
            overlineContent = { Text(row.label) },
            headlineContent = {
                Text(
                    if (row.cache == null) row.value else value, maxLines = 4, overflow = TextOverflow.Ellipsis,
                )
            },
            colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        )
    } else {
        CopyableValueTarget(row.label, row.value, copy, modifier = Modifier.fillMaxWidth()) { copied ->
            ListItem(
                overlineContent = { Text(row.label) },
                headlineContent = {
                    CopyableValue(
                        row.value, MaterialTheme.typography.bodyLarge, copied,
                        modifier = Modifier.fillMaxWidth(), endAligned = false,
                    )
                },
                colors = ListItemDefaults.colors(containerColor = Color.Transparent),
            )
        }
    }
}

private fun copyInfoValue(context: Context, row: SessionInfoRowModel) {
    val text = row.copyText ?: return
    val clip = ClipData.newPlainText(row.label, text)
    clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
}
