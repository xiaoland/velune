package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.conversation.RuntimeResourceKind

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryEditorPage(
    model: LibraryModel,
    device: LibraryDevice,
    selection: LibrarySelection,
    actions: LibraryPageActions,
) {
    val peer = device.connection.peer
    val edit = device.edits[selection]
    var tried by remember(peer, selection, device.confirmedEpoch, edit == null) { mutableStateOf(false) }
    val ready = edit == null && !device.busy && (selection is LibrarySelection.New || device.listedNow)
    LaunchedEffect(peer, selection, device.confirmedEpoch, ready) {
        if (ready && !tried) {
            tried = true
            model.open(peer, selection)
        }
    }
    var confirmDelete by remember(peer, selection) { mutableStateOf(false) }
    var disabling by remember(peer, selection) { mutableStateOf<String?>(null) }
    var showTargets by rememberSaveable(peer, selection) { mutableStateOf(false) }
    val title = edit?.draft?.kind?.editorTitle(creating = selection is LibrarySelection.New) ?: L10n.text("资源库")
    val id = (selection as? LibrarySelection.Existing)?.id
    LibraryScaffold(
        title, actions, busy = device.loading || device.busy || device.refreshing,
        extraActions = {
            if (id != null) EditorMenu(device, edit, actions.refresh, revert = { model.revert(peer, selection) }, delete = { confirmDelete = true })
        },
        bottomBar = { if (edit != null) SaveBar(model, device, selection, edit, actions) { showTargets = true } },
    ) { modifier ->
        LazyColumn(modifier) {
            // The failed read is the only action available here. Retrying starts a real request.
            val failure = device.notice?.takeIf { tried && ready && device.listedNow }
            if (failure != null) {
                item(key = "readFailure") {
                    ListItem(
                        headlineContent = { Text(failure, color = MaterialTheme.colorScheme.error) },
                        trailingContent = { TextButton(onClick = { model.open(peer, selection) }) { Text(L10n.text("重试")) } },
                    )
                }
                return@LazyColumn
            }
            libraryStatus(model, device)
            if (edit == null) {
                if (device.listedNow) item(key = "loading") {
                    ListItem(
                        headlineContent = { Text(L10n.text("正在读取资源…")) },
                        leadingContent = { CircularProgressIndicator(Modifier.padding(4.dp)) },
                    )
                }
            } else {
                val enabled = !device.busy
                val change: DraftChange = { transform -> model.edit(peer, selection, transform) }
                item(key = "name") {
                    DraftField(L10n.text("名称"), edit.draft.name, enabled, { value -> change { it.copy(name = value) } })
                }
                kindFields(
                    edit.draft, enabled, change,
                    skillNames = device.catalog?.resources(RuntimeResourceKind.SKILLS)?.map { it.name }.orEmpty(),
                    mcp = { McpEditor(edit, enabled, change) { text -> model.setInvalidJson(peer, selection, text) } },
                )
            }
        }
    }
    val name = edit?.saved?.name.orEmpty()
    if (showTargets && id != null && edit != null) {
        ModalBottomSheet(
            onDismissRequest = { showTargets = false },
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        ) {
            Text(L10n.text("启用范围"), style = MaterialTheme.typography.titleLarge, modifier = Modifier.padding(horizontal = 24.dp))
            LazyColumn(Modifier.fillMaxWidth().padding(bottom = 16.dp)) {
                item(key = "scope") {
                    ListItem(
                        headlineContent = { Text(name) },
                        supportingContent = if (edit.draft.kind == RuntimeResourceKind.USER_INSTRUCTIONS) ({
                            Text(L10n.text("每个代理可以启用一份用户指令。"))
                        }) else null,
                    )
                }
                libraryStatus(model, device)
                libraryTargets(model, device, id, edit.dirty) { disabling = it }
            }
        }
    }
    if (id != null) LibraryTargetDialogs(model, device, id)
    if (confirmDelete && id != null) {
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            title = { Text(L10n.text("删除“{value}”？", name)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmDelete = false
                    model.delete(peer, id) { actions.replaceSelection(selection, null) }
                }) { Text(L10n.text("删除"), color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = false }) { Text(L10n.text("取消")) } },
        )
    }
    disabling?.let { runtimeId ->
        AlertDialog(
            onDismissRequest = { disabling = null },
            title = { Text(L10n.text("在 {0} 上停用“{1}”？", device.runtimeName(runtimeId), name)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(L10n.text("选择保留或删除此代理中的原生内容。"))
                    if (id != null) {
                        TextButton(onClick = { disabling = null; model.resolve(peer, id, runtimeId, ResourceBindingResolution.UNMANAGE) }) {
                            Text(L10n.text("保留原生内容"))
                        }
                        TextButton(onClick = { disabling = null; model.resolve(peer, id, runtimeId, ResourceBindingResolution.REMOVE) }) {
                            Text(L10n.text("删除原生内容"), color = MaterialTheme.colorScheme.error)
                        }
                    }
                }
            },
            confirmButton = {},
            dismissButton = { TextButton(onClick = { disabling = null }) { Text(L10n.text("取消")) } },
        )
    }
}

@Composable
private fun EditorMenu(device: LibraryDevice, edit: LibraryEdit?, refresh: () -> Unit, revert: () -> Unit, delete: () -> Unit) {
    var open by remember { mutableStateOf(false) }
    IconButton(onClick = { open = true }) { Icon(Icons.Filled.MoreVert, L10n.text("更多操作")) }
    DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
        if (edit?.dirty == true) DropdownMenuItem(
            text = { Text(L10n.text("还原")) }, onClick = { open = false; revert() }, enabled = !device.busy,
        )
        DropdownMenuItem(
            text = { Text(L10n.text("刷新资源库")) }, onClick = { open = false; refresh() },
            enabled = device.connected && !device.refreshing && !device.busy,
        )
        if (edit != null) {
            HorizontalDivider()
            DropdownMenuItem(
                text = { Text(L10n.text("删除…")) }, onClick = { open = false; delete() }, enabled = !device.busy && device.listedNow,
            )
        }
    }
}

@Composable
private fun SaveBar(
    model: LibraryModel,
    device: LibraryDevice,
    selection: LibrarySelection,
    edit: LibraryEdit,
    actions: LibraryPageActions,
    showTargets: () -> Unit,
) {
    val peer = device.connection.peer
    val problem = when {
        edit.invalidJson != null -> L10n.text("请修正 JSON 后再保存。")
        else -> edit.draft.problem()
    }
    val reason = when {
        !device.listedNow -> if (device.connected) L10n.text("正在读取资源库…") else L10n.text("设备离线")
        else -> problem
    }
    val saveLabel = when (selection) {
        is LibrarySelection.New -> L10n.text("创建")
        is LibrarySelection.Existing -> if ((device.catalog?.enabledCount(selection.id) ?: 0) > 0) {
            L10n.text("保存并同步")
        } else L10n.text("保存")
    }
    Surface {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                if (selection is LibrarySelection.Existing) {
                    TextButton(onClick = showTargets) { Text(L10n.text("启用范围")) }
                } else if (edit.dirty) {
                    TextButton(onClick = { model.revert(peer, selection) }, enabled = !device.busy) { Text(L10n.text("还原")) }
                }
                Spacer(Modifier.weight(1f))
                Button(
                    onClick = { model.save(peer, selection) { id -> actions.replaceSelection(selection, LibrarySelection.Existing(id)) } },
                    enabled = edit.dirty && problem == null && device.listedNow && !device.busy,
                ) { Text(saveLabel) }
            }
            if (edit.dirty && reason != null) {
                Text(reason, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}
