package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp

/** Brings unmanaged native files of one agent into the library; clashing names are left for the agent's own list. */
@Composable
internal fun LibraryImportPage(model: LibraryModel, device: LibraryDevice, runtimeId: String, actions: LibraryPageActions) {
    val peer = device.connection.peer
    val listing = device.imports[runtimeId]
    val sources = device.catalog?.sources(runtimeId).orEmpty()
    val entries = device.catalog?.entries(runtimeId)
    val idle = device.listedNow && !device.busy
    val candidatesCurrent = listing?.entries == entries
    LaunchedEffect(peer, runtimeId, device.listedNow, entries) {
        if (device.listedNow && entries != null && listing?.entries != entries) model.loadImports(peer, runtimeId)
    }
    val candidates = listing?.candidates.orEmpty().filter { candidate ->
        entries.orEmpty().any { it.kind == candidate.kind && it.path == candidate.path }
    }
    val selectable = candidates.filter { it.selectable }.map { it.id }.toSet()
    val all = selectable.isNotEmpty() && listing != null && listing.chosen.containsAll(selectable)
    LibraryScaffold(
        title = L10n.text("从 {value} 导入", device.runtimeName(runtimeId)),
        actions = actions,
        busy = device.busy,
        bottomBar = {
            if (listing != null && candidates.isNotEmpty()) {
                Row(
                    Modifier.fillMaxWidth().padding(16.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TextButton(
                        onClick = { model.chooseImport(peer, runtimeId, if (all) emptySet() else selectable) },
                        enabled = idle && candidatesCurrent && selectable.isNotEmpty(),
                    ) { Text(if (all) L10n.text("全不选") else L10n.text("全选")) }
                    Button(onClick = { model.adoptChosen(peer, runtimeId) }, enabled = idle && candidatesCurrent && listing.chosen.isNotEmpty()) {
                        Text(L10n.text("导入 {value} 项", listing.chosen.size))
                    }
                }
            }
        },
    ) { modifier ->
        LazyColumn(modifier) {
            libraryStatus(model, device)
            if (!device.listedNow && listing == null) return@LazyColumn
            sources.forEach { source ->
                val caption = source.caption() ?: return@forEach
                item(key = "source/${source.kind.name}") {
                    ListItem(
                        headlineContent = { Text(source.kind.title()) },
                        supportingContent = { Text(caption, color = if (source.failure != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant) },
                        trailingContent = { if (source.failure != null) TextButton(onClick = { model.retryImports(peer, runtimeId) }, enabled = idle && !device.loading) { Text(L10n.text("重试")) } },
                    )
                }
            }
            when {
                listing == null || (listing.candidates == null && listing.failure == null) -> item(key = "loading") {
                    ListItem(headlineContent = { Text(L10n.text("正在读取代理内容…")) })
                }
                listing.failure != null -> item(key = "failure") {
                    ListItem(
                        headlineContent = { Text(checkNotNull(listing.failure), color = MaterialTheme.colorScheme.error) },
                        trailingContent = {
                            TextButton(onClick = { model.retryImports(peer, runtimeId) }, enabled = idle) { Text(L10n.text("重试")) }
                        },
                    )
                }
                else -> {
                    listing.result?.let { result -> item(key = "result") { ListItem(headlineContent = { Text(result) }) } }
                    listing.skipped.forEachIndexed { index, message ->
                        item(key = "candidate-failure/$index") {
                            ListItem(headlineContent = { Text(message, color = MaterialTheme.colorScheme.error) },
                                trailingContent = { TextButton(onClick = { model.retryImports(peer, runtimeId) }, enabled = idle && !device.loading) { Text(L10n.text("重试")) } })
                        }
                    }
                    if (candidates.isNotEmpty()) {
                        item(key = "hint") {
                            Text(
                                L10n.text("导入的内容会继续启用于该代理，并按资源库格式重写。"),
                                style = MaterialTheme.typography.bodySmall,
                                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                            )
                        }
                        items(candidates, key = { it.id }) { candidate ->
                            val checked = candidate.id in listing.chosen
                            val enabled = candidate.selectable && idle && candidatesCurrent
                            ListItem(
                                modifier = Modifier.toggleable(value = checked, enabled = enabled, role = Role.Checkbox) { selected ->
                                    model.chooseImport(peer, runtimeId, if (selected) listing.chosen + candidate.id else listing.chosen - candidate.id)
                                },
                                headlineContent = { Text(candidate.name) },
                                supportingContent = {
                                    Column {
                                        Text(candidate.path, style = MaterialTheme.typography.bodySmall)
                                        if (candidate.clashes) Text(L10n.text("已有同名的“{value}”。请在代理内容列表逐项处理。", candidate.name))
                                        candidate.notes.forEach { Text(L10n.text("无法带入：{value}", L10n.diagnostic(it))) }
                                    }
                                },
                                leadingContent = { Checkbox(checked, onCheckedChange = null, enabled = enabled) },
                            )
                        }
                    } else if (listing.result == null && listing.skipped.isEmpty() && sources.all { it.caption() == null }) {
                        item(key = "empty") { ListItem(headlineContent = { Text(L10n.text("没有可导入的内容")) }) }
                    }
                }
            }
        }
    }
}
