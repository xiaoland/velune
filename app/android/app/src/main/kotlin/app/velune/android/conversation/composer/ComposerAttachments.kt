package app.velune.android

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.composerAttachmentByteLimit
import app.velune.bindings.application.composerAttachmentSizeIssue
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

data class ComposerFileUpload(val name: String, val observedBytes: ULong, val content: ByteArray?) {
    fun requireContent(): ByteArray = content ?: error(L10n.text("{0}：{1}", name, composerAttachmentSizeIssue(observedBytes)?.let(L10n::diagnostic) ?: L10n.text("附件过大")))
}

internal data class ComposerFileChip(
    val id: String,
    val name: String,
    val status: String? = null,
    val loading: Boolean = false,
    val unavailable: Boolean = false,
    val retry: (() -> Unit)? = null,
)

@Composable
internal fun ComposerAttachmentChips(
    attachments: List<ComposerFileChip>,
    enabled: Boolean,
    remove: (String) -> Unit,
    showFileRows: Boolean = false,
) {
    if (showFileRows) {
        Column(Modifier.fillMaxWidth()) {
            attachments.forEach { attachment ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(attachment.name, style = MaterialTheme.typography.labelLarge,
                            maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                        attachment.status?.let {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                if (attachment.loading) CircularProgressIndicator(Modifier.size(12.dp), strokeWidth = 1.5.dp)
                                Text(it, style = MaterialTheme.typography.bodySmall,
                                    color = if (attachment.unavailable) MaterialTheme.colorScheme.error
                                    else MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }
                    attachment.retry?.let { retry ->
                        IconButton(enabled = enabled, onClick = retry) {
                            Icon(Icons.Filled.Refresh, contentDescription = L10n.text("重新读取附件 {value}", attachment.name),
                                modifier = Modifier.size(textActionIconSize(MaterialTheme.typography.labelLarge)))
                        }
                    }
                    IconButton(enabled = enabled, onClick = { remove(attachment.id) }) {
                        Icon(Icons.Filled.Close, contentDescription = L10n.text("移除附件 {value}", attachment.name),
                            modifier = Modifier.size(textActionIconSize(MaterialTheme.typography.labelLarge)))
                    }
                }
            }
        }
        return
    }
    BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)) {
        val gap = 8.dp
        // Keep both remove buttons reachable without scrolling when the draft has two files.
        val chipLimit = if (attachments.size == 2) (maxWidth - gap) / 2 else maxWidth
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(gap)) {
            attachments.forEach { attachment ->
                Surface(
                    modifier = Modifier.widthIn(max = chipLimit),
                    color = MaterialTheme.colorScheme.surfaceContainerHigh,
                    shape = MaterialTheme.shapes.small,
                    border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f, fill = false).padding(start = 12.dp).widthIn(max = 220.dp)) {
                            Text(attachment.name, style = MaterialTheme.typography.labelLarge,
                                maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                            attachment.status?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
                        }
                        IconButton(enabled = enabled, onClick = { remove(attachment.id) }, modifier = Modifier.size(48.dp)) {
                            Icon(Icons.Filled.Close, contentDescription = L10n.text("移除附件 {value}", attachment.name), modifier = Modifier.size(18.dp))
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun rememberComposerAttachmentPicker(
    addAttachments: (List<suspend () -> ComposerFileUpload>) -> Unit,
): () -> Unit {
    val resolver = LocalContext.current.contentResolver
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        addAttachments(uris.map { uri -> suspend { readAttachment(resolver, uri) } })
    }
    return { picker.launch(arrayOf("*/*")) }
}

@Composable
internal fun ComposerAttachmentIcon(enabled: Boolean, uploading: Boolean, choose: () -> Unit) {
    IconButton(
        modifier = Modifier.size(48.dp),
        enabled = enabled && !uploading,
        onClick = choose,
    ) {
        if (uploading) {
            CircularProgressIndicator(
                Modifier.size(18.dp).semantics { contentDescription = L10n.text("正在添加附件") },
                strokeWidth = 2.dp,
            )
        } else {
            Icon(Icons.Outlined.AttachFile, contentDescription = L10n.text("添加附件"))
        }
    }
}

private suspend fun readAttachment(resolver: ContentResolver, uri: Uri): ComposerFileUpload =
    withContext(Dispatchers.IO) {
        var name = L10n.text("未命名文件")
        try {
            val limit = composerAttachmentByteLimit().toInt()
            val size = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { row ->
                if (!row.moveToFirst()) return@use null
                val nameIndex = row.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIndex >= 0) row.getString(nameIndex)?.takeIf { it.isNotBlank() }?.let { name = it }
                val sizeIndex = row.getColumnIndex(OpenableColumns.SIZE)
                if (sizeIndex >= 0 && !row.isNull(sizeIndex)) row.getLong(sizeIndex) else null
            }
            if (size != null && size > limit) return@withContext ComposerFileUpload(name, size.toULong(), null)
            val bytes = checkNotNull(resolver.openInputStream(uri)).use { input ->
                val output = ByteArrayOutputStream()
                val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                while (true) {
                    ensureActive()
                    val count = input.read(buffer)
                    if (count < 0) break
                    val observed = output.size() + count
                    if (observed > limit) return@withContext ComposerFileUpload(name, observed.toULong(), null)
                    output.write(buffer, 0, count)
                }
                output.toByteArray()
            }
            ComposerFileUpload(name, bytes.size.toULong(), bytes)
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            error(L10n.text("无法读取“{value}”，请重新选择文件", name))
        }
    }
