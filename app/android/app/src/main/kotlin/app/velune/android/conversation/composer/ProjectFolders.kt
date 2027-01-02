package app.velune.android

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.velune.bindings.application.ProjectLibraryResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal val Site.canBrowse get() = !agent.isCloudWorkspace() && agent.environmentId != null

@Composable
internal fun ProjectFolders(
    context: NewSessionContext,
    site: Site,
    dismiss: () -> Unit,
    choose: ((NewConversationDestination) -> Unit)? = null,
    editDirectory: ((String) -> Unit)? = null,
) {
    val peer = site.device.peerId
    val environment = site.agent.environmentId ?: return
    var displayed by remember { mutableStateOf<ProjectLibraryResult.Folders?>(null) }
    var path by remember { mutableStateOf<String?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    var failure by remember { mutableStateOf<String?>(null) }
    var naming by remember { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }
    fun visit(next: String?) {
        failure = null
        loading = true
        path = next
        attempt++
    }
    LaunchedEffect(peer, environment, attempt) {
        try {
            displayed = context.browseFolders(peer, environment, path)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            failure = e.describe()
        } finally {
            loading = false
        }
    }
    Dialog(onDismissRequest = { if (!saving) dismiss() }, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.safeDrawingPadding()) {
                Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                    TextButton(onClick = dismiss) { Text(L10n.text("取消")) }
                    Text(site.device.name, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                    TextButton(onClick = { visit(null) }, enabled = !loading) { Text(L10n.text("主目录")) }
                }
                Text(site.agent.environmentLabel ?: site.agent.name, Modifier.padding(horizontal = 20.dp),
                    style = MaterialTheme.typography.labelMedium)
                val current = displayed
                if (current != null) Text(current.path, Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                    style = MaterialTheme.typography.bodyMedium)
                if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
                failure?.let {
                    Text(it, Modifier.padding(horizontal = 20.dp), color = MaterialTheme.colorScheme.error)
                    TextButton(onClick = { visit(path) }, modifier = Modifier.padding(start = 12.dp)) { Text(L10n.text("重试")) }
                }
                if (current != null) {
                    key(current.path) {
                        LazyColumn(Modifier.weight(1f)) {
                            current.parent?.let { parent ->
                                item { SetupChoice(L10n.text("上级目录"), enabled = !loading) { visit(parent) } }
                            }
                            items(current.children, key = { it }) { child ->
                                SetupChoice(lastPathComponent(child), enabled = !loading) { visit(child) }
                            }
                            if (current.children.isEmpty()) item {
                                Text(L10n.text("没有子文件夹"), Modifier.padding(20.dp), style = MaterialTheme.typography.bodyMedium)
                            }
                        }
                    }
                    HorizontalDivider()
                    Row(Modifier.fillMaxWidth().padding(16.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                        if (choose != null) OutlinedButton(onClick = { naming = true }, enabled = !loading) {
                            Text(L10n.text("存为项目"))
                        }
                        Button(enabled = !loading, onClick = {
                            editDirectory?.invoke(current.path)
                            choose?.invoke(site.destination().copy(cwd = current.path, oneTimeDirectory = true))
                        }) { Text(L10n.text("使用此目录")) }
                    }
                    if (naming && choose != null) {
                        val scope = rememberCoroutineScope()
                        var name by remember { mutableStateOf(lastPathComponent(current.path)) }
                        var error by remember { mutableStateOf<String?>(null) }
                        AlertDialog(
                            onDismissRequest = { if (!saving) naming = false },
                            title = { Text(L10n.text("存为项目")) },
                            text = {
                                Column {
                                    Text(current.path, style = MaterialTheme.typography.bodySmall)
                                    OutlinedTextField(name, { name = it }, enabled = !saving, singleLine = true,
                                        label = { Text(L10n.text("项目名称")) })
                                    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                                }
                            },
                            dismissButton = { TextButton(enabled = !saving, onClick = { naming = false }) { Text(L10n.text("取消")) } },
                            confirmButton = {
                                TextButton(enabled = !saving && name.isNotBlank(), onClick = {
                                    saving = true
                                    scope.launch {
                                        try {
                                            val id = context.createProject(peer, site.agent.id, current.path, name.trim())
                                            naming = false
                                            choose(site.destination().copy(cwd = current.path, projectId = id, projectName = name.trim()))
                                        } catch (e: CancellationException) {
                                            throw e
                                        } catch (e: Exception) {
                                            error = e.describe()
                                        } finally {
                                            saving = false
                                        }
                                    }
                                }) { Text(L10n.text("保存并使用")) }
                            },
                        )
                    }
                }
            }
        }
    }
}
