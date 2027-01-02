package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.application.ResourceSyncState

/** One row per agent: switch, state in words, and the actions that state allows. */
internal fun LazyListScope.libraryTargets(
    model: LibraryModel,
    device: LibraryDevice,
    id: String,
    dirty: Boolean,
    disable: (String) -> Unit,
) {
    val catalog = device.catalog ?: return
    val peer = device.connection.peer
    val available = catalog.runtimes.filter { catalog.state(id, it.runtimeId) is ResourceSyncState.NotEnabled }
    if (dirty) {
        item(key = "targets-note") {
            Text(L10n.text("启用时写入已保存的内容。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
        }
    }
    if (catalog.runtimes.isEmpty()) {
        item(key = "targets-empty") { ListItem(headlineContent = { Text(L10n.text("还没有代理。")) }) }
    }
    items(catalog.runtimes, key = { "target/${it.runtimeId}" }) { runtime ->
        TargetRow(model, device, id, runtime.runtimeId, runtime.name, catalog.observation(id, runtime.runtimeId), dirty, disable)
    }
    if (available.size > 1) {
        item(key = "targets-all") {
            TextButton(
                onClick = { model.enable(peer, id, available.map { it.runtimeId }) },
                enabled = device.listedNow && !device.busy,
                modifier = Modifier.padding(horizontal = 8.dp),
            ) { Text(L10n.text("全部启用")) }
        }
    }
}

@Composable
private fun TargetRow(
    model: LibraryModel,
    device: LibraryDevice,
    id: String,
    runtimeId: String,
    name: String,
    observation: app.velune.bindings.application.ResourceSyncObservation?,
    dirty: Boolean,
    disable: (String) -> Unit,
) {
    val peer = device.connection.peer
    val idle = device.listedNow && !device.busy
    val state = observation?.lastGood?.state
    val failure = observation?.failure
    ListItem(
        headlineContent = { Text(name) },
        supportingContent = {
            Column {
                if (state != null) Text(state.title(), color = if (state.needsAttention) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
                failure?.let { Text(it.message(observation?.lastGood?.observedAtMs), color = MaterialTheme.colorScheme.error) }
                if (state == null && failure == null) Text(state.title())
            }
        },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                if (failure != null) TextButton(onClick = { model.requestRefresh(peer, manual = true) }, enabled = !device.loading && device.connected) { Text(L10n.text("重试")) }
                if (state is ResourceSyncState.Pending) {
                    TextButton(onClick = { model.enable(peer, id, listOf(runtimeId)) }, enabled = idle) { Text(L10n.text("同步")) }
                } else if (state != null && state.needsAttention) {
                    ResolveMenu(model, peer, id, runtimeId, state, dirty, idle)
                }
                if (state != null) Switch(
                    checked = state.enabled,
                    onCheckedChange = { on -> if (on) model.enable(peer, id, listOf(runtimeId)) else disable(runtimeId) },
                    enabled = idle && state !is ResourceSyncState.Unsupported,
                    modifier = Modifier.semantics { contentDescription = name },
                )
            }
        },
    )
}

@Composable
private fun ResolveMenu(model: LibraryModel, peer: String, id: String, runtimeId: String, state: ResourceSyncState, dirty: Boolean, idle: Boolean) {
    var open by remember { mutableStateOf(false) }
    fun choose(action: () -> Unit) { open = false; action() }
    IconButton(onClick = { open = true }, enabled = idle) {
        Icon(Icons.Filled.MoreVert, contentDescription = L10n.text("处理同步状态"))
    }
    DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
        if (state is ResourceSyncState.Drifted) {
            DropdownMenuItem(text = { Text(L10n.text("查看差异…")) }, onClick = { choose { model.showDrift(peer, id, runtimeId) } })
            DropdownMenuItem(
                text = { Text(L10n.text("用原生内容更新资源库…")) }, enabled = !dirty,
                onClick = { choose { model.prepareTakeNative(peer, id, runtimeId) } },
            )
        }
        DropdownMenuItem(
            text = { Text(if (state is ResourceSyncState.Missing) L10n.text("按资源库重新创建") else L10n.text("用资源库的内容覆盖")) },
            onClick = { choose { model.resolve(peer, id, runtimeId, ResourceBindingResolution.OVERWRITE) } },
        )
        DropdownMenuItem(
            text = { Text(L10n.text("不再同步，保留原生内容")) },
            onClick = { choose { model.resolve(peer, id, runtimeId, ResourceBindingResolution.UNMANAGE) } },
        )
        if (dirty && state is ResourceSyncState.Drifted) {
            Text(L10n.text("请先保存或还原修改。"), style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
        }
    }
}

/** Confirmations that wait for the user; kept outside the list so scrolling cannot dismiss them. */
@Composable
internal fun LibraryTargetDialogs(model: LibraryModel, device: LibraryDevice, id: String) {
    val peer = device.connection.peer
    val catalog = device.catalog ?: return
    device.overwrite?.takeIf { it.templateId == id }?.let { request ->
        AlertDialog(
            onDismissRequest = { model.dismissOverwrite(peer) },
            title = { Text(L10n.text("覆盖已有原生内容？")) },
            text = {
                Text(request.conflicts.joinToString("\n") { (runtimeId, paths) ->
                    L10n.text("{0}：{1}", device.runtimeName(runtimeId), paths.joinToString(L10n.text("、")))
                })
            },
            confirmButton = { TextButton(onClick = { model.confirmOverwrite(peer) }) { Text(L10n.text("覆盖")) } },
            dismissButton = { TextButton(onClick = { model.dismissOverwrite(peer) }) { Text(L10n.text("取消")) } },
        )
    }
    device.takeNative?.takeIf { it.templateId == id }?.let { request ->
        val others = catalog.runtimes.filter { it.runtimeId != request.runtimeId && catalog.state(id, it.runtimeId).enabled }.map { it.name }
        val replaced = if (others.isEmpty()) L10n.text("资源库中的版本将被替换。")
        else L10n.text("资源库中的版本将被替换，并写入 {value}。", others.joinToString(L10n.text("、")))
        AlertDialog(
            onDismissRequest = { model.dismissTakeNative(peer) },
            title = { Text(L10n.text("用 {0} 中的内容更新“{1}”？", device.runtimeName(request.runtimeId), catalog.summary(id)?.name.orEmpty())) },
            text = { Text((listOf(replaced) + request.notes.map(L10n::diagnostic)).joinToString("\n")) },
            confirmButton = { TextButton(onClick = { model.confirmTakeNative(peer) }) { Text(L10n.text("更新资源库")) } },
            dismissButton = { TextButton(onClick = { model.dismissTakeNative(peer) }) { Text(L10n.text("取消")) } },
        )
    }
}
