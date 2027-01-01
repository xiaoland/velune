package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.first

/** 正文倒序排列。按实测行高把所选问题放在视口上方，下面留给它自己的回复。 */
internal suspend fun LazyListState.revealOutlineTurn(index: Int, key: String) {
    scrollToItem(index)
    val layout = layoutInfo
    val row = layout.visibleItemsInfo.firstOrNull { it.key == key } ?: return
    val height = layout.viewportEndOffset - layout.afterContentPadding
    if (height > 0 && row.size > 0) scrollToItem(row.index, row.size - height)
}

internal fun currentOutlineKey(
    outlineKeys: Set<String>,
    rows: List<TranscriptRow>,
    visibleKeys: List<String>,
): String? {
    visibleKeys.firstOrNull { it in outlineKeys }?.let { return it }
    val first = rows.indexOfFirst { it.key in visibleKeys }.coerceAtLeast(0)
    // The transcript is newest first. A reply belongs to the nearest earlier prompt.
    return rows.asSequence().drop(first).firstOrNull { it.key in outlineKeys }?.key
        ?: rows.asReversed().firstOrNull { it.key in outlineKeys }?.key
}

internal sealed interface TranscriptPanel : java.io.Serializable {
    data object Outline : TranscriptPanel
    data class Details(val key: String, val fromOutline: Boolean = false) : TranscriptPanel
}

@Composable
internal fun TranscriptSheet(
    route: TranscriptPanel,
    navigate: (TranscriptPanel?) -> Unit,
    entries: List<TranscriptEntry>,
    labels: Map<String, HarnessLabel>,
    outline: List<OutlineTurn>,
    current: String?,
    paging: HistoryPagingState?,
    connected: Boolean,
    loadOlder: () -> Unit,
    refresh: () -> Unit,
    jump: (String) -> Unit,
) {
    // Keep the list owner alive through drill-down, including its first visible key and offset.
    val list = rememberLazyListState(outline.indexOfFirst { it.key == current }.coerceAtLeast(0))
    val back: (() -> Unit)? = if (route is TranscriptPanel.Details && route.fromOutline) {
        { navigate(TranscriptPanel.Outline) }
    } else null
    ActionSheet(dismiss = { navigate(null) }, navigateUp = back) {
        when (route) {
            TranscriptPanel.Outline -> OutlinePage(outline, current, paging, connected, loadOlder, refresh, list, jump) {
                navigate(TranscriptPanel.Details(it, fromOutline = true))
            }
            is TranscriptPanel.Details -> {
                val work = entries.firstOrNull { it.key == route.key } as? TranscriptEntry.Work
                if (work != null && work.hasDetails) {
                    TurnDetailsPage(work, work.settings?.runtimeId?.let(labels::get), back)
                } else {
                    LaunchedEffect(route) { if (back != null) back() else navigate(null) }
                }
            }
        }
    }
}

@Composable
private fun OutlinePage(
    outline: List<OutlineTurn>,
    current: String?,
    paging: HistoryPagingState?,
    connected: Boolean,
    loadOlder: () -> Unit,
    refresh: () -> Unit,
    list: LazyListState,
    jump: (String) -> Unit,
    details: (String) -> Unit,
) {
    val canLoad = connected && paging?.hasOlder == true && !paging.loadingOlder
    val failure = paging?.olderFailure
    LaunchedEffect(list, paging?.olderCursor, canLoad, failure, outline.size) {
        if (!canLoad || failure != null || paging?.requiresRefresh == true) return@LaunchedEffect
        // 起初填满可见区域。此后只有读到顶部才取上一页，不能仅因新游标出现就读完整段历史。
        snapshotFlow {
            list.layoutInfo.totalItemsCount == outline.size && !list.canScrollBackward &&
                (!list.canScrollForward || list.isScrollInProgress && list.lastScrolledBackward)
        }.first { it }
        loadOlder()
    }
    SheetPageTitle(L10n.text("大纲"))
    if (paging?.hasOlder == true) {
        val loading = L10n.text("正在读取更早消息")
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 6.dp).heightIn(min = 48.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val reading = connected && paging.loadingOlder
            if (reading) CircularProgressIndicator(
                Modifier.size(16.dp).semantics { contentDescription = loading }, strokeWidth = 2.dp,
            )
            Text(failure ?: if (reading) loading else L10n.text("更早消息"),
                style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
            if (failure != null || canLoad) {
                val expired = paging.requiresRefresh
                TextButton(onClick = if (expired) refresh else loadOlder, enabled = canLoad) {
                    Text(when {
                        expired -> L10n.text("刷新会话")
                        failure != null -> L10n.text("重试")
                        else -> L10n.text("加载更早")
                    })
                }
            }
        }
    } else if (outline.isEmpty()) {
        Text(L10n.text("没有用户消息"), Modifier.padding(horizontal = 24.dp, vertical = 12.dp))
    }
    LazyColumn(state = list, modifier = Modifier.navigationBarsPadding().padding(bottom = 16.dp)) {
        items(outline, key = { it.key }) { turn ->
            val active = turn.key == current
            ListItem(
                headlineContent = { Text(turn.preview, maxLines = 2, overflow = TextOverflow.Ellipsis) },
                supportingContent = turn.timestampUnixMs?.let { time -> { Text(formatMessageTime(time)) } },
                trailingContent = turn.detailsKey?.let { key ->
                    {
                        IconButton(onClick = { details(key) }) {
                            Icon(Icons.Outlined.Info, contentDescription = L10n.text("本轮执行详情"), modifier = Modifier.size(20.dp))
                        }
                    }
                },
                colors = ListItemDefaults.colors(
                    containerColor = if (active) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent,
                ),
                modifier = Modifier.clickable { jump(turn.key) }.semantics { selected = active },
            )
        }
    }
}
