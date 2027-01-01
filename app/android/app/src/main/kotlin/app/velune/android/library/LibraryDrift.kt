package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.application.ResourceDriftFile

private class DriftRow(val key: String, val path: String?, val line: DiffLine?, val note: String?)

private fun driftRows(files: List<ResourceDriftFile>, noDifference: String, binary: String): List<DriftRow> =
    files.flatMapIndexed { index, file ->
        val head = DriftRow("h$index", file.path, null, null)
        val body = when {
            file.binary -> listOf(DriftRow("b$index", null, null, binary))
            else -> lineDiff(file.native, file.library).let { lines ->
                if (lines.none { it.mark != DiffMark.SAME }) listOf(DriftRow("n$index", null, null, noDifference))
                else lines.mapIndexed { n, line -> DriftRow("l$index.$n", null, line, null) }
            }
        }
        listOf(head) + body
    }

/** What the agent's native files differ in from the library, with the three ways to settle it. */
@Composable
internal fun LibraryDriftPage(model: LibraryModel, device: LibraryDevice, actions: LibraryPageActions) {
    val review = checkNotNull(device.drift)
    val peer = device.connection.peer
    val id = review.templateId
    val name = device.catalog?.summary(id)?.name.orEmpty()
    val runtime = device.runtimeName(review.runtimeId)
    val idle = device.listedNow && !device.busy
    val clean = !device.dirty(LibrarySelection.Existing(id))
    val noDifference = L10n.text("没有差异。")
    val binary = L10n.text("二进制文件，无法逐行比较。")
    val rows = remember(review.files) { review.files?.let { driftRows(it, noDifference, binary) }.orEmpty() }
    LibraryScaffold(
        title = L10n.text("“{0}”在 {1} 中的改动", name, runtime),
        actions = actions,
        busy = device.busy,
        bottomBar = {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!clean) Text(L10n.text("请先保存或还原修改。"), style = MaterialTheme.typography.bodySmall)
                Button(
                    onClick = { model.resolve(peer, id, review.runtimeId, ResourceBindingResolution.OVERWRITE) },
                    enabled = idle,
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(L10n.text("用资源库覆盖")) }
                OutlinedButton(
                    onClick = { model.resolve(peer, id, review.runtimeId, ResourceBindingResolution.UNMANAGE) },
                    enabled = idle,
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(L10n.text("保留原生内容并停止同步")) }
                OutlinedButton(
                    onClick = { model.prepareTakeNative(peer, id, review.runtimeId) },
                    enabled = idle && clean,
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(L10n.text("用原生内容更新资源库…")) }
                TextButton(onClick = { model.closeDrift(peer) }, modifier = Modifier.fillMaxWidth()) { Text(L10n.text("取消")) }
            }
        },
    ) { modifier ->
        LazyColumn(modifier) {
            libraryStatus(model, device)
            when {
                review.failure != null -> item(key = "failure") {
                    ListItem(headlineContent = { Text(checkNotNull(review.failure), color = MaterialTheme.colorScheme.error) })
                }
                review.files == null -> item(key = "loading") { ListItem(headlineContent = { Text(L10n.text("正在读取差异…")) }) }
                else -> {
                    item(key = "legend") {
                        Text(
                            L10n.text("− 当前原生内容     + 覆盖后（资源库）"),
                            style = MaterialTheme.typography.labelMedium,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                        )
                    }
                    items(rows, key = { it.key }) { row -> DriftRowView(row) }
                }
            }
        }
    }
    LibraryTargetDialogs(model, device, id)
}

@Composable
private fun DriftRowView(row: DriftRow) {
    val scheme = MaterialTheme.colorScheme
    when {
        row.path != null -> Column {
            HorizontalDivider()
            Text(
                row.path,
                style = MaterialTheme.typography.titleSmall,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            )
        }
        row.note != null -> Text(row.note, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 16.dp))
        row.line != null -> {
            val (mark, color) = when (row.line.mark) {
                DiffMark.SAME -> " " to scheme.onSurfaceVariant
                DiffMark.REMOVED -> "−" to scheme.error
                DiffMark.ADDED -> "+" to scheme.primary
            }
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp)) {
                Text(mark, color = color, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
                Text(
                    row.line.text,
                    color = color,
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(start = 8.dp),
                )
            }
        }
    }
}
