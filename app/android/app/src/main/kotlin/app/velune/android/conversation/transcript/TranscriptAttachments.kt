package app.velune.android

import android.Manifest
import android.app.Activity
import android.content.ContextWrapper
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.text.format.Formatter
import android.webkit.MimeTypeMap
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.view.WindowCompat
import app.velune.bindings.application.AttachmentContent
import app.velune.bindings.application.AttachmentRange
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredImageSource
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.HistoryPageMessageReference
import app.velune.bindings.LinkedFile
import app.velune.bindings.conversation.ConversationSummary
import java.io.File
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import kotlin.math.roundToInt

internal data class ChatAttachment(
    val messageId: String,
    val stamp: ULong,
    val block: UInt,
    val name: String,
    val size: ULong?,
    val isImage: Boolean,
    val mime: String,
) {
    val key: String get() = "$messageId/$stamp/$block"
}

internal fun DeliveredMessage.chatAttachment(index: Int, offset: Int = 0): ChatAttachment? {
    return when (val item = blocks[index]) {
        is DeliveredBlock.File -> {
            val name = lastPathComponent(item.path)
            val extension = name.substringAfterLast('.', "").lowercase(Locale.ROOT)
            ChatAttachment(id, stamp, (index + offset).toUInt(), name, item.bytes, false,
                MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: "application/octet-stream")
        }
        is DeliveredBlock.Image -> {
            val mime = item.mediaType ?: "image/png"
            val extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(mime) ?: "png"
            val name = (item.source as? DeliveredImageSource.Path)?.path?.let(::lastPathComponent) ?: L10n.text("图片.{value}", extension)
            ChatAttachment(id, stamp, (index + offset).toUInt(), name, null, true, mime)
        }
        else -> null
    }
}

class ChatAttachmentActions(
    val cacheScope: String,
    val openLink: (suspend (messageId: String, stamp: ULong, href: String, cache: String) -> LinkedFile)? = null,
    val read: suspend (messageId: String, stamp: ULong, block: UInt, range: AttachmentRange?) -> AttachmentContent,
)

internal fun ConversationModel.chatAttachments(conversation: ConversationSummary, runtime: String) = ChatAttachmentActions(
    cacheScope = "$peer/$runtime/" + conversation.id,
    openLink = { message, stamp, href, cache ->
        observe {
            it.openTranscriptLink(
                runtime, conversation.id, HistoryPageMessageReference(message, stamp), href, cache,
            )
        }
    },
    read = { message, stamp, block, range ->
        observe {
            if (range == null) it.readDeliveredAttachment(runtime, conversation.id, message, block, stamp)
            else it.readDeliveredAttachmentRange(runtime, conversation.id, message, block, stamp, range)
        }
    },
)

private const val ATTACHMENT_PART_BYTES = 1_048_576u

internal suspend fun readAttachmentParts(
    read: suspend (AttachmentRange) -> AttachmentContent,
    progress: (Float) -> Unit,
): ByteArray {
    val first = read(AttachmentRange(0uL, ATTACHMENT_PART_BYTES))
    val total = first.totalBytes ?: return first.bytes
    check(total <= 0x7fff_ffffuL) { L10n.text("附件过大") }
    val bytes = ByteArray(total.toInt())
    var offset = 0
    var part = first
    while (true) {
        check(part.totalBytes == total) { L10n.text("附件在读取期间发生变化") }
        check(part.bytes.isNotEmpty() || offset == bytes.size) { L10n.text("附件读取中断") }
        check(offset + part.bytes.size <= bytes.size) { L10n.text("附件在读取期间发生变化") }
        part.bytes.copyInto(bytes, offset)
        offset += part.bytes.size
        progress(if (total == 0uL) 1f else offset.toFloat() / total.toFloat())
        if (offset == bytes.size) return bytes
        currentCoroutineContext().ensureActive()
        part = read(AttachmentRange(offset.toULong(), ATTACHMENT_PART_BYTES))
    }
}

private val attachmentCache by lazy { mutableMapOf<String, TranscriptAttachmentCache>() }

internal class ChatAttachmentController(
    private val context: Context,
    private val owner: ChatAttachmentActions,
    private val scope: CoroutineScope,
    private val notify: suspend (String) -> Unit,
) {
    private val cache = synchronized(attachmentCache) {
        val directory = File(context.cacheDir, "transcript-attachments")
        attachmentCache.getOrPut(directory.absolutePath) { TranscriptAttachmentCache(directory) }
    }
    private val reading = Semaphore(2)
    val downloads = mutableStateMapOf<String, Float?>()
    private val downloadJobs = mutableMapOf<String, Job>()
    var image by mutableStateOf<ChatAttachment?>(null)
    var linkedFile by mutableStateOf<LinkedFileRequest?>(null)
    var saveTarget by mutableStateOf<ChatAttachment?>(null)

    suspend fun content(item: ChatAttachment, progress: (Float) -> Unit = {}): File = withContext(Dispatchers.IO) {
        val identity = owner.cacheScope + "/" + item.key
        reading.withPermit {
            cache.get(identity, item.name) ?: cache.store(identity, item.name, readAttachmentParts(
                read = { range -> owner.read(item.messageId, item.stamp, item.block, range) },
                progress = progress,
            ))
        }
    }

    fun cancel(item: ChatAttachment) {
        downloadJobs[item.key]?.cancel()
    }

    fun open(item: ChatAttachment) {
        if (item.isImage) image = item
        else download(item) { file ->
            openFile(file, item.mime)?.let { notify(it) }
        }
    }

    fun openLink(message: DeliveredMessage, href: String) {
        val open = owner.openLink ?: return
        linkedFile = LinkedFileRequest {
            val cache = File(context.cacheDir, "transcript-attachments")
            open(message.id, message.stamp, href, cache.absolutePath)
        }
    }

    fun openFile(file: File, mime: String): String? = try {
        context.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri(file), mime)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION))
        null
    } catch (_: ActivityNotFoundException) {
        L10n.text("没有可打开此文件的应用")
    }

    fun share(item: ChatAttachment) = download(item) { file -> shareFile(file, item.mime, item.name) }

    fun shareFile(file: File, mime: String, name: String = file.name) {
        val uri = uri(file)
        val send = Intent(Intent.ACTION_SEND).setType(mime).putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        send.clipData = ClipData.newRawUri(name, uri)
        context.startActivity(Intent.createChooser(send, null))
    }

    fun save(item: ChatAttachment, destination: Uri) = download(item) { file ->
        withContext(Dispatchers.IO) { write(file, destination) }
        notify(L10n.text("已保存"))
    }

    fun savePhoto(item: ChatAttachment) = download(item) { file ->
        withContext(Dispatchers.IO) {
            val attributes = ContentValues().apply {
                put(MediaStore.Images.Media.DISPLAY_NAME, item.name)
                put(MediaStore.Images.Media.MIME_TYPE, item.mime)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/Velune")
                    put(MediaStore.Images.Media.IS_PENDING, 1)
                }
            }
            val resolver = context.contentResolver
            val destination = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, attributes)
                ?: error(L10n.text("无法创建相册文件"))
            try {
                write(file, destination)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    val published = ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }
                    check(resolver.update(destination, published, null, null) == 1) { L10n.text("无法发布相册文件") }
                }
            } catch (error: Exception) {
                resolver.delete(destination, null, null)
                throw error
            }
        }
        notify(L10n.text("已保存到相册"))
    }

    private fun download(item: ChatAttachment, use: suspend (File) -> Unit) {
        if (item.key in downloads) return
        downloads[item.key] = null
        downloadJobs[item.key] = scope.launch {
            val failure = try {
                use(content(item) { fraction -> scope.launch(Dispatchers.Main) { if (item.key in downloads) downloads[item.key] = fraction } })
                null
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                error.describe()
            } finally {
                downloads.remove(item.key)
                downloadJobs.remove(item.key)
            }
            if (failure != null) notify(failure)
        }
    }

    private fun uri(file: File): Uri = FileProvider.getUriForFile(context, context.packageName + ".fileprovider", file)

    fun write(file: File, destination: Uri) {
        val stream = context.contentResolver.openOutputStream(destination, "wt") ?: error(L10n.text("无法写入目标文件"))
        stream.use { output -> file.inputStream().use { input -> input.copyTo(output) } }
    }
}

@Composable
internal fun rememberChatAttachments(actions: ChatAttachmentActions?): ChatAttachmentController? {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snackbars = LocalAppSnackbars.current
    return remember(context, actions?.cacheScope) {
        actions?.let { ChatAttachmentController(context, it, scope) { message -> snackbars.state.showSnackbar(message) } }
    }
}

@Composable
internal fun ChatAttachmentItem(
    item: ChatAttachment,
    controller: ChatAttachmentController,
    saveAs: (ChatAttachment) -> Unit,
) {
    if (item.isImage) AttachmentThumbnail(item, controller)
    else {
        var menu by remember(item.key) { mutableStateOf(false) }
        val downloading = item.key in controller.downloads
        val fraction = controller.downloads[item.key]
        val context = LocalContext.current
        Surface(shape = RoundedCornerShape(10.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh) {
            Box {
                ListItem(
                    headlineContent = { Text(item.name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) },
                    supportingContent = {
                        Text(when {
                            fraction != null -> L10n.text("正在下载 {value}%", (fraction * 100).roundToInt())
                            downloading -> L10n.text("正在下载…")
                            item.size != null -> Formatter.formatShortFileSize(context, item.size.toLong())
                            else -> L10n.text("大小未知")
                        })
                    },
                    leadingContent = {
                        if (downloading) Box(Modifier.size(24.dp), contentAlignment = Alignment.Center) {
                            if (fraction != null) CircularProgressIndicator({ fraction }, Modifier.size(18.dp), strokeWidth = 2.dp)
                            else CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                        } else Icon(Icons.AutoMirrored.Outlined.InsertDriveFile, contentDescription = null)
                    },
                    trailingContent = if (downloading) ({
                        IconButton(onClick = { controller.cancel(item) }) {
                            Icon(Icons.Filled.Close, contentDescription = L10n.text("停止下载"))
                        }
                    }) else null,
                    colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerHigh),
                    modifier = Modifier.combinedClickable(enabled = !downloading, role = Role.Button,
                        onClickLabel = L10n.text("打开附件"), onLongClickLabel = L10n.text("附件操作"),
                        onClick = { controller.open(item) }, onLongClick = { menu = true }),
                )
                DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                    DropdownMenuItem(text = { Text(L10n.text("保存到…")) }, onClick = { menu = false; saveAs(item) })
                    DropdownMenuItem(text = { Text(L10n.text("分享")) }, onClick = { menu = false; controller.share(item) })
                }
            }
        }
    }
}

@Composable
private fun AttachmentThumbnail(item: ChatAttachment, controller: ChatAttachmentController) {
    var visible by remember(item.key) { mutableStateOf(false) }
    var bitmap by remember(item.key) { mutableStateOf<Bitmap?>(null) }
    var failed by remember(item.key) { mutableStateOf(false) }
    var attempt by remember(item.key) { mutableIntStateOf(0) }
    val pixels = with(LocalDensity.current) { 360.dp.roundToPx() }
    LaunchedEffect(item.key, visible, attempt) {
        if (visible && bitmap == null && !failed) {
            try {
                bitmap = decodeAttachment(controller.content(item), pixels)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                failed = true
            }
        }
    }
    val image = bitmap
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = RoundedCornerShape(10.dp),
        modifier = Modifier.onGloballyPositioned { coordinates ->
            val bounds = coordinates.boundsInWindow()
            visible = bounds.height > 0 && bounds.width > 0
        },
    ) {
        if (image != null) {
            Image(image.asImageBitmap(), L10n.text("查看图片"), modifier = Modifier.heightIn(max = 160.dp)
                .combinedClickable(role = Role.Button, onClick = { controller.open(item) }), contentScale = ContentScale.Fit)
        } else Box(Modifier.fillMaxWidth().heightIn(min = 100.dp), contentAlignment = Alignment.Center) {
            if (failed) Row(verticalAlignment = Alignment.CenterVertically) {
                Text(L10n.text("无法加载"), style = MaterialTheme.typography.bodyMedium)
                IconButton(onClick = { failed = false; attempt++ }) { Icon(Icons.Filled.Refresh, L10n.text("重试加载图片")) }
            } else CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
        }
    }
}

internal suspend fun decodeAttachment(file: File, target: Int): Bitmap = withContext(Dispatchers.IO) {
    ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
        val width = info.size.width
        val height = info.size.height
        val scale = minOf(1.0, target.toDouble() / maxOf(width, height))
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        decoder.setTargetSize((width * scale).roundToInt().coerceAtLeast(1), (height * scale).roundToInt().coerceAtLeast(1))
    }
}

@Composable
internal fun rememberAttachmentSave(controller: ChatAttachmentController?): (ChatAttachment) -> Unit {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val item = controller?.saveTarget
        controller?.saveTarget = null
        if (item != null) result.data?.data?.let { controller.save(item, it) }
    }
    return { item ->
        controller?.saveTarget = item
        picker.launch(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
            .setType(item.mime).putExtra(Intent.EXTRA_TITLE, item.name))
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ChatAttachmentGallery(
    attachments: List<ChatAttachment>,
    list: LazyListState,
    controller: ChatAttachmentController,
    saveAs: (ChatAttachment) -> Unit,
    close: () -> Unit,
) {
    BackHandler(onBack = close)
    Scaffold(topBar = {
        TopAppBar(title = { Text(L10n.text("聊天附件")) }, navigationIcon = {
            IconButton(onClick = close) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回")) }
        })
    }, snackbarHost = { LocalAppSnackbars.current.host() }) { padding ->
        LazyColumn(Modifier.fillMaxSize().padding(padding).padding(horizontal = 16.dp),
            state = list, verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            items(attachments, key = ChatAttachment::key) { ChatAttachmentItem(it, controller, saveAs) }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ChatImageViewer(item: ChatAttachment, controller: ChatAttachmentController) {
    var bitmap by remember(item.key) { mutableStateOf<Bitmap?>(null) }
    var failed by remember(item.key) { mutableStateOf(false) }
    var attempt by remember(item.key) { mutableIntStateOf(0) }
    var menu by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val snackbars = LocalAppSnackbars.current
    val context = LocalContext.current
    val storagePermission = Manifest.permission.WRITE_EXTERNAL_STORAGE
    val storageRequest = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) controller.savePhoto(item)
        else scope.launch { snackbars.state.showSnackbar(L10n.text("需要存储权限才能保存到相册")) }
    }
    var showBar by remember(item.key) { mutableStateOf(true) }
    val activity = generateSequence(context) { (it as? ContextWrapper)?.baseContext }.filterIsInstance<Activity>().firstOrNull()
    DisposableEffect(activity) {
        val window = activity?.window
        val systemBars = window?.let { WindowCompat.getInsetsController(it, it.decorView) }
        val lightStatus = systemBars?.isAppearanceLightStatusBars
        val lightNavigation = systemBars?.isAppearanceLightNavigationBars
        systemBars?.isAppearanceLightStatusBars = false
        systemBars?.isAppearanceLightNavigationBars = false
        onDispose {
            if (lightStatus != null) systemBars.isAppearanceLightStatusBars = lightStatus
            if (lightNavigation != null) systemBars.isAppearanceLightNavigationBars = lightNavigation
        }
    }
    val close = { controller.image = null }
    BackHandler(onBack = close)
    LaunchedEffect(item, attempt) {
        try {
            bitmap = decodeAttachment(controller.content(item), 3072)
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            failed = true
        }
    }
    Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
        val image = bitmap
        when {
            image != null -> ZoomableChatImage(image, item.name, showBar) { showBar = !showBar }
            failed -> Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(L10n.text("无法加载"), color = Color.White)
                TextButton(onClick = { failed = false; attempt++ }) { Text(L10n.text("重试"), color = Color.White) }
            }
            else -> CircularProgressIndicator(color = Color.White)
        }
        if (showBar) TopAppBar(
            title = { Text(item.name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) },
            modifier = Modifier.align(Alignment.TopCenter),
            colors = TopAppBarDefaults.topAppBarColors(
                containerColor = Color.Black.copy(alpha = 0.58f),
                titleContentColor = Color.White,
                navigationIconContentColor = Color.White,
                actionIconContentColor = Color.White,
            ),
            navigationIcon = { IconButton(onClick = close) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回")) } },
            actions = {
                val busy = item.key in controller.downloads
                IconButton(onClick = { menu = true }, enabled = bitmap != null && !busy) { Icon(Icons.Filled.MoreVert, L10n.text("图片操作")) }
                DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                    DropdownMenuItem(text = { Text(L10n.text("分享")) }, onClick = { menu = false; controller.share(item) })
                    DropdownMenuItem(text = { Text(L10n.text("保存到相册")) }, onClick = {
                        menu = false
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q ||
                            ContextCompat.checkSelfPermission(context, storagePermission) == PackageManager.PERMISSION_GRANTED
                        ) controller.savePhoto(item) else storageRequest.launch(storagePermission)
                    })
                }
            },
        )
        Box(Modifier.align(Alignment.BottomCenter).navigationBarsPadding()) { snackbars.host() }
    }
}

@Composable
internal fun ZoomableChatImage(bitmap: Bitmap, name: String, showBar: Boolean, toggleBar: () -> Unit) {
    var scale by remember(bitmap) { mutableStateOf(1f) }
    var offset by remember(bitmap) { mutableStateOf(Offset.Zero) }
    Box(Modifier.fillMaxSize().clipToBounds().semantics {
        onClick(label = if (showBar) L10n.text("隐藏图片工具栏") else L10n.text("显示图片工具栏")) { toggleBar(); true }
    }.pointerInput(toggleBar) {
        detectTapGestures(onTap = { toggleBar() })
    }.pointerInput(bitmap) {
        detectTransformGestures { centroid, pan, zoom, _ ->
            val next = (scale * zoom).coerceIn(1f, 8f)
            val viewport = Offset(size.width / 2f, size.height / 2f)
            val fitted = minOf(size.width.toFloat() / bitmap.width, size.height.toFloat() / bitmap.height)
            val dx = ((fitted * bitmap.width * next - size.width) / 2f).coerceAtLeast(0f)
            val dy = ((fitted * bitmap.height * next - size.height) / 2f).coerceAtLeast(0f)
            val movement = (centroid - viewport - offset) * (1f - next / scale)
            val proposed = offset + movement + pan
            offset = Offset(proposed.x.coerceIn(-dx, dx), proposed.y.coerceIn(-dy, dy))
            scale = next
        }
    }) {
        Image(bitmap.asImageBitmap(), name, Modifier.fillMaxSize().graphicsLayer {
            scaleX = scale
            scaleY = scale
            translationX = offset.x
            translationY = offset.y
        }, contentScale = ContentScale.Fit)
    }
}
