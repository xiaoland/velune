package app.velune.android

import android.graphics.Bitmap
import android.graphics.Typeface
import android.text.SpannableString
import android.text.Spanned
import android.text.style.BackgroundColorSpan
import android.webkit.MimeTypeMap
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.view.doOnLayout
import app.velune.bindings.LinkedFile
import app.velune.bindings.LinkedFilePage
import app.velune.bindings.LinkedFileText
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal class LinkedFileRequest(val read: suspend () -> LinkedFile)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LinkedFilePreview(
    request: LinkedFileRequest,
    controller: ChatAttachmentController,
    close: () -> Unit,
) {
    var linked by remember { mutableStateOf<LinkedFile?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(attempt) {
        failure = null
        try {
            linked = withContext(Dispatchers.IO) { request.read() }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            failure = error.describe()
        }
    }
    DisposableEffect(Unit) { onDispose { linked?.text?.close() } }
    Dialog(onDismissRequest = close, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        val document = linked
        val file = remember(document) { document?.let { File(it.path) } }
        val text = document?.text
        val mime = remember(file) {
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(file?.extension?.lowercase())
                ?: if (text != null) "text/plain" else "application/octet-stream"
        }
        val snackbar = remember { SnackbarHostState() }
        val scope = rememberCoroutineScope()
        fun action(run: suspend () -> String?) {
            scope.launch {
                val notice = try {
                    run()
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    error.describe()
                }
                if (notice != null) snackbar.showSnackbar(notice)
            }
        }
        val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument(mime)) { target ->
            if (target != null && file != null) action {
                withContext(Dispatchers.IO) { controller.write(file, target) }
                L10n.text("已保存")
            }
        }
        var showBar by remember { mutableStateOf(true) }
        var menu by remember { mutableStateOf(false) }
        val page = remember(text) { mutableStateOf(text?.page(null)) }
        val line = page.value?.line
        Scaffold(
            snackbarHost = { SnackbarHost(snackbar) },
            topBar = {
                if (showBar) TopAppBar(
                    title = {
                        Column {
                            Text(file?.name ?: L10n.text("打开文件"), maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                            if (line != null) Text(L10n.text("第 {value} 行", line.toString()),
                                style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
                        }
                    },
                    navigationIcon = {
                        IconButton(onClick = close) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回")) }
                    },
                    actions = {
                        if (file != null) {
                            IconButton(onClick = { menu = true }) { Icon(Icons.Filled.MoreVert, L10n.text("更多操作")) }
                            DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                                DropdownMenuItem(text = { Text(L10n.text("用其他应用打开")) }, onClick = {
                                    menu = false
                                    action { controller.openFile(file, mime) }
                                })
                                DropdownMenuItem(text = { Text(L10n.text("保存到…")) }, onClick = {
                                    menu = false
                                    save.launch(file.name)
                                })
                                DropdownMenuItem(text = { Text(L10n.text("分享")) }, onClick = {
                                    menu = false
                                    action { controller.shareFile(file, mime); null }
                                })
                            }
                        }
                    },
                )
            },
        ) { padding ->
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) {
                val issue = failure
                val current = page.value
                when {
                    issue != null -> Column(Modifier.padding(24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(issue, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
                        TextButton(onClick = { attempt++ }) { Text(L10n.text("重试")) }
                    }
                    file == null -> CircularProgressIndicator()
                    text != null && current != null -> LinkedText(text, current) { page.value = it }
                    else -> LinkedMedia(file, mime, showBar, { showBar = !showBar }) {
                        action { controller.openFile(file, mime) }
                    }
                }
            }
        }
    }
}

@Composable
private fun LinkedMedia(file: File, mime: String, showBar: Boolean, toggleBar: () -> Unit, open: () -> Unit) {
    var bitmap by remember(file) { mutableStateOf<Bitmap?>(null) }
    var loading by remember(file) { mutableStateOf(mime.startsWith("image/")) }
    LaunchedEffect(file) {
        if (loading) {
            try {
                bitmap = decodeAttachment(file, 3072)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                // Some image formats require a different viewer.
            } finally {
                loading = false
            }
        }
    }
    val image = bitmap
    when {
        image != null -> ZoomableChatImage(image, file.name, showBar, toggleBar)
        loading -> CircularProgressIndicator()
        else -> Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(L10n.text("无法预览此文件"), color = MaterialTheme.colorScheme.onSurfaceVariant)
            TextButton(onClick = open) { Text(L10n.text("用其他应用打开")) }
        }
    }
}

@Composable
private fun LinkedText(text: LinkedFileText, page: LinkedFilePage, change: (LinkedFilePage) -> Unit) {
    if (page.text.isEmpty()) {
        Text(L10n.text("文件为空"), color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }
    val colors = MaterialTheme.colorScheme
    Column(Modifier.fillMaxSize()) {
        key(page.index, colors) {
            SelectableFileText(page, colors.onSurface, colors.primary.copy(alpha = .18f), Modifier.weight(1f).fillMaxWidth())
        }
        if (page.count > 1u) {
            HorizontalDivider()
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween) {
                TextButton(enabled = page.index > 0u, onClick = { change(text.page(page.index - 1u)) }) { Text(L10n.text("上一页")) }
                Text((page.index + 1u).toString() + " / " + page.count, style = MaterialTheme.typography.labelLarge)
                TextButton(enabled = page.index + 1u < page.count, onClick = { change(text.page(page.index + 1u)) }) { Text(L10n.text("下一页")) }
            }
        }
    }
}

@Composable
private fun SelectableFileText(page: LinkedFilePage, color: Color, highlight: Color, modifier: Modifier) {
    val fontSize = MaterialTheme.typography.bodyMedium.fontSize.value
    // AndroidView can draw outside its allocated height. A scrolled native
    // document must end above the paging controls and gesture area.
    AndroidView(modifier = modifier.padding(vertical = 8.dp).clipToBounds(), factory = { context ->
        val start = page.highlightStart.toInt()
        val content = TextView(context).apply {
            val inset = (16 * resources.displayMetrics.density).toInt()
            setPadding(inset, inset / 2, inset, inset / 2)
            setTextColor(color.toArgb())
            typeface = Typeface.MONOSPACE
            textSize = fontSize
            setLineSpacing(0f, 1.15f)
            setTextIsSelectable(true)
            text = SpannableString(page.text).apply {
                if (page.highlightLength != 0u) setSpan(BackgroundColorSpan(highlight.toArgb()), start,
                    start + page.highlightLength.toInt(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            }
        }
        ScrollView(context).apply {
            addView(content)
            if (page.line != null) doOnLayout {
                val layout = content.layout ?: return@doOnLayout
                val top = layout.getLineTop(layout.getLineForOffset(start)) + content.paddingTop
                val firstLine = layout.getLineForVertical((top - height / 3).coerceAtLeast(0))
                if (firstLine > 0) scrollTo(0, layout.getLineTop(firstLine) + content.paddingTop)
            }
        }
    })
}
