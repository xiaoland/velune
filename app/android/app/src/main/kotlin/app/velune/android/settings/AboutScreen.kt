package app.velune.android

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import java.io.IOException
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

data class LegalDocument(val asset: String, private val source: String) {
    val title: String get() = L10n.text(source)
}

private val documents = listOf(
    LegalDocument("NOTICE.md", "声明与第三方组件"),
    LegalDocument("LICENSE", "Velune AGPL-3.0-only 许可证"),
    LegalDocument("rust-licenses.txt", "Rust 组件许可"),
    LegalDocument("Apache-2.0.txt", "Apache License 2.0"),
    LegalDocument("MPL-2.0.txt", "Mozilla Public License 2.0"),
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AboutScreen(updates: AppUpdates?, back: () -> Unit, open: (LegalDocument) -> Unit) {
    val context = LocalContext.current
    val uriHandler = LocalUriHandler.current
    val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName }
    Scaffold(topBar = {
        TopAppBar(
            title = { Text(L10n.text("关于")) },
            navigationIcon = { IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) } },
        )
    }) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState()).padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Column(Modifier.fillMaxWidth().padding(vertical = 16.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Box(Modifier.size(72.dp).background(MaterialTheme.colorScheme.surfaceContainerHigh, RoundedCornerShape(18.dp)), contentAlignment = Alignment.Center) {
                    Image(painterResource(R.drawable.ic_launcher_foreground), contentDescription = null, modifier = Modifier.size(72.dp))
                }
                Text("Velune", style = MaterialTheme.typography.titleLarge, modifier = Modifier.padding(top = 8.dp))
                Text(L10n.text("版本 {value}", version.orEmpty()), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                var failed by remember { mutableStateOf(false) }
                TextButton(onClick = {
                    val tag = "v${version.orEmpty()}"
                    failed = try {
                        uriHandler.openUri("$VELUNE_RELEASES/download/$tag/velune-$tag-source.tar.gz")
                        false
                    } catch (_: IllegalArgumentException) {
                        true
                    }
                }) { Text(L10n.text("对应源码归档")) }
                if (failed) Text(L10n.text("无法打开源码链接，请检查浏览器设置。"), color = MaterialTheme.colorScheme.error)
            }
            if (updates != null) AppUpdateRow(updates)
            Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, shape = RoundedCornerShape(16.dp)) {
                Text(
                    L10n.text("连接可信设备后，你可以远程操作会话。代理与会话在执行设备或绑定的运行环境中运行。\n\n界面布局参考了同类开源移动客户端 HAPI、Lody 与 Happy，代码为 Velune 独立编写。详见“声明与第三方组件”。"),
                    style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(16.dp),
                )
            }
            Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, shape = RoundedCornerShape(16.dp)) {
                Column {
                    documents.forEach { document ->
                        ListItem(
                            headlineContent = { Text(document.title) },
                            trailingContent = { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) },
                            colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                            modifier = Modifier.clickable { open(document) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AppUpdateRow(updates: AppUpdates) {
    val context = LocalContext.current
    val status by updates.status.collectAsStateWithLifecycle()
    val action: (() -> Unit)?
    val headline: String
    val detail: String?
    when (val current = status) {
        UpdateStatus.Idle, UpdateStatus.Current, UpdateStatus.CheckFailed -> {
            headline = L10n.text("检查更新")
            detail = when (current) {
                UpdateStatus.Current -> L10n.text("已是最新版本")
                UpdateStatus.CheckFailed -> L10n.text("无法检查更新，点此重试")
                else -> null
            }
            action = { updates.checkForUpdate() }
        }
        UpdateStatus.Checking -> {
            headline = L10n.text("正在检查更新…")
            detail = null
            action = null
        }
        is UpdateStatus.Available -> {
            headline = L10n.text("下载 {value}", current.release.version)
            detail = if (current.downloadFailed) L10n.text("下载或校验失败，点此重试") else null
            action = { updates.download(current.release) }
        }
        is UpdateStatus.Downloading -> {
            headline = L10n.text("正在下载更新…")
            detail = current.progress?.let { if (it == 100) L10n.text("正在校验 APK…") else "$it%" }
            action = null
        }
        is UpdateStatus.Ready -> {
            headline = L10n.text("安装 {value}", current.release.version)
            detail = if (current.needsPermission) L10n.text("允许 Velune 安装应用后，返回此处继续") else null
            action = { updates.install(current.release, context) }
        }
        is UpdateStatus.InstallFailed -> {
            headline = L10n.text("安装 {value}", current.release.version)
            detail = L10n.text("无法打开系统安装界面，点此重试")
            action = { updates.install(current.release, context) }
        }
    }
    ListItem(
        headlineContent = { Text(headline) },
        supportingContent = detail?.let { { Text(it) } },
        trailingContent = if (action != null) {
            { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null) }
        } else null,
        colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        modifier = Modifier.clip(RoundedCornerShape(16.dp)).semantics {
            if (status !is UpdateStatus.Downloading) liveRegion = LiveRegionMode.Polite
        }.then(
            if (action != null) Modifier.clickable(onClick = action) else Modifier,
        ),
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LegalDocumentScreen(document: LegalDocument, back: () -> Unit) {
    val context = LocalContext.current
    var text by remember(document) { mutableStateOf<String?>(null) }
    var failed by remember(document) { mutableStateOf(false) }
    LaunchedEffect(document) {
        try {
            text = withContext(Dispatchers.IO) { context.assets.open(document.asset).bufferedReader().use { it.readText() } }
        } catch (_: IOException) {
            failed = true
        }
    }
    Scaffold(topBar = {
        TopAppBar(
            title = { Text(document.title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            navigationIcon = { IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) } },
        )
    }) { padding ->
        val loaded = text
        when {
            failed -> Box(Modifier.fillMaxSize().padding(padding)) { Banner(L10n.text("无法读取“{value}”", document.title)) }
            loaded == null -> Box(Modifier.fillMaxSize().padding(padding)) { CircularProgressIndicator(Modifier.align(Alignment.Center)) }
            document.asset.endsWith(".md") -> SelectionContainer {
                Markdown(loaded, Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState()).padding(16.dp), style = MaterialTheme.typography.bodyMedium)
            }
            else -> {
                val paragraphs = remember(loaded) { loaded.split("\n\n") }
                LazyColumn(Modifier.fillMaxSize().padding(padding), contentPadding = PaddingValues(16.dp)) {
                    itemsIndexed(paragraphs) { _, paragraph ->
                        Text(paragraph + "\n", style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
                    }
                }
            }
        }
    }
}
