package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.Computer
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun NewConversationSelectors(
    context: NewSessionContext,
    enabled: Boolean,
    onProject: () -> Unit,
    onDevice: () -> Unit,
    onManage: () -> Unit,
) {
    val devices = context.devices.map { it.first }
    val current = devices.firstOrNull { it.peerId == context.peer }
    val showDevice = devices.count { it.enabled && it.status.tone == Tone.Positive } > 1
    Column {
        BoxWithConstraints {
            val projectWidth = if (showDevice) maxWidth * 0.5f else maxWidth
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                DestinationChip(context.projectTitle, L10n.text("选择项目"), Icons.Outlined.Folder, enabled, onProject,
                    Modifier.widthIn(max = projectWidth))
                if (showDevice) {
                    DestinationChip(current?.name ?: L10n.text("选择设备"), L10n.text("选择执行设备"), Icons.Outlined.Computer, enabled,
                        onDevice, Modifier.weight(1f, fill = false), overflow = TextOverflow.MiddleEllipsis)
                }
            }
        }
        if (context.requiresProjectRepair()) {
            Row(Modifier.fillMaxWidth().padding(start = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(L10n.text("当前项目目录不可用"), Modifier.weight(1f), style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                TextButton(enabled = enabled, onClick = onManage) { Text(L10n.text("管理项目")) }
            }
        }
    }
}

@Composable
private fun DestinationChip(
    label: String,
    actionLabel: String,
    icon: ImageVector,
    enabled: Boolean,
    open: () -> Unit,
    modifier: Modifier,
    overflow: TextOverflow = TextOverflow.Ellipsis,
) {
    AssistChip(
        onClick = open,
        label = { Text(label, maxLines = 1, overflow = overflow) },
        enabled = enabled,
        modifier = modifier.semantics { onClick(label = actionLabel, action = null) },
        leadingIcon = { Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp)) },
        trailingIcon = { Icon(Icons.Filled.ArrowDropDown, contentDescription = null, modifier = Modifier.size(16.dp)) },
    )
}

@Composable
internal fun NewConversationProjects(
    context: NewSessionContext,
    query: String,
    changeQuery: (String) -> Unit,
    choose: (NewConversationDestination) -> Unit,
    select: (ProjectOption?) -> Unit,
    manage: () -> Unit,
) {
    val projects = remember(context.devices) { context.projects() }
    val currentSite = context.noProjectSites().find { it.device.peerId == context.peer && it.agent.id == context.target.runtimeId }
    var browsing by remember { mutableStateOf(false) }
    val needle = query.trim()
    val visible = projects.filter { project ->
        project.project.name.contains(needle, ignoreCase = true) ||
            project.detail?.contains(needle, ignoreCase = true) == true ||
            project.project.directories.any { it.contains(needle, ignoreCase = true) }
    }
    Column(Modifier.fillMaxSize()) {
        OutlinedTextField(
            value = query, onValueChange = changeQuery, label = { Text(L10n.text("搜索项目")) }, singleLine = true,
            leadingIcon = { Icon(Icons.Filled.Search, contentDescription = null) },
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        )
        LazyColumn(Modifier.weight(1f)) {
            items(visible, key = { "${it.device.peerId}/${it.project.project}" }) { project ->
                val current = context.isCurrentProject(project)
                SetupChoice(project.project.name, project.detail, selected = current) { select(project) }
            }
            if (L10n.text("无项目").contains(needle)) item(key = "no-project") {
                SetupChoice(L10n.text("无项目"), selected = context.destination.projectId == null && context.target.cwd == null) { select(null) }
            } else if (visible.isEmpty()) item(key = "no-matches") {
                Text(L10n.text("没有匹配的项目"), Modifier.padding(20.dp), style = MaterialTheme.typography.bodyMedium)
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.SpaceBetween) {
            TextButton(onClick = manage) { Text(L10n.text("管理项目")) }
            if (currentSite?.canBrowse == true) Button(onClick = { browsing = true }) {
                Text(L10n.text("选择文件夹"))
            }
        }
    }
    if (browsing && currentSite != null) {
        key(currentSite.device.peerId, currentSite.agent.environmentId, currentSite.agent.id) {
            ProjectFolders(context, currentSite, dismiss = { browsing = false }, choose = {
                browsing = false
                choose(it)
            })
        }
    }
}

@Composable
internal fun NewConversationProjectTargets(
    context: NewSessionContext,
    project: ProjectOption,
    choose: (NewConversationDestination) -> Unit,
    manage: () -> Unit,
) {
    val sites = context.activeSites(project)
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            ListItem(
                headlineContent = { Text(project.project.name) },
                supportingContent = project.detail?.let { { Text(it) } },
            )
        }
        items(sites, key = { it.agent.id }) { site ->
            SetupChoice(site.agent.name, L10n.text("设备：{0}\n运行环境：{1}", site.device.name, site.agent.environmentLabel ?: L10n.text("未确认"))) { choose(site.destination()) }
        }
        if (sites.isEmpty()) item {
            ListItem(
                headlineContent = { Text(L10n.text("当前没有可用的执行目标")) },
                supportingContent = { Text(L10n.text("检查设备连接或项目的目录配置。")) },
                trailingContent = { TextButton(onClick = manage) { Text(L10n.text("管理项目")) } },
            )
        }
    }
}

@Composable
internal fun NewConversationProjectManagement(
    context: NewSessionContext,
    initial: ProjectOption?,
    choose: (NewConversationDestination) -> Unit,
    finish: () -> Unit,
) {
    val projects = remember(context.devices) { context.projects() }
    var selectedKey by remember(initial) { mutableStateOf(initial?.let { it.device.peerId to it.project.project }) }
    val selected = projects.find { (it.device.peerId to it.project.project) == selectedKey } ?: initial?.takeIf {
        selectedKey == (it.device.peerId to it.project.project)
    }
    val agents = selected?.let(context::activeSites) ?: context.noProjectSites()
    var siteKey by remember(selectedKey) { mutableStateOf<Pair<String, String>?>(null) }
    val site = agents.find { (it.device.peerId to it.agent.id) == siteKey }
        ?: agents.find { it.device.peerId == context.peer && it.agent.id == context.target.runtimeId }
        ?: agents.singleOrNull()
    var directory by remember(site, selectedKey) { mutableStateOf(site?.project?.directories?.firstOrNull().orEmpty()) }
    var otherDirectories by remember(site, selectedKey) {
        mutableStateOf(site?.project?.directories.orEmpty().drop(1).joinToString("\n"))
    }
    var failure by remember { mutableStateOf<String?>(null) }
    var saving by remember { mutableStateOf(false) }
    var browsing by remember(site, selectedKey) { mutableStateOf(false) }
    if (browsing && site != null) {
        ProjectFolders(context, site, dismiss = { browsing = false }, editDirectory = {
            directory = it
            failure = null
            browsing = false
        })
    }
    var choosingProject by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Box(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                OutlinedButton(onClick = { choosingProject = true }, enabled = !saving, modifier = Modifier.fillMaxWidth()) {
                    Text(selected?.label?.title ?: L10n.text("指定一次性目录"), Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                    Icon(Icons.Filled.ArrowDropDown, contentDescription = L10n.text("选择要管理的项目"))
                }
                DropdownMenu(expanded = choosingProject, onDismissRequest = { choosingProject = false }) {
                    for (project in projects) {
                        DropdownMenuItem(text = {
                            Column {
                                Text(project.project.name)
                                project.label.details(project.device.name)?.let { detail ->
                                    Text(detail, style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }, onClick = {
                            selectedKey = project.device.peerId to project.project.project
                            choosingProject = false
                            failure = null
                        })
                    }
                    DropdownMenuItem(text = { Text(L10n.text("指定一次性目录")) }, onClick = {
                        selectedKey = null
                        choosingProject = false
                        failure = null
                    })
                }
            }
        }
        if (agents.size > 1) item {
            Text(L10n.text("执行目标"), Modifier.padding(horizontal = 16.dp, vertical = 12.dp), style = MaterialTheme.typography.labelLarge)
        }
        if (agents.size > 1) items(agents) { candidate ->
            SetupChoice(candidate.agent.name, L10n.text("设备：{0}\n运行环境：{1}", candidate.device.name, candidate.agent.environmentLabel ?: L10n.text("未确认")),
                selected = candidate == site, enabled = !saving) {
                siteKey = candidate.device.peerId to candidate.agent.id
                failure = null
            }
        }
        if (site != null) item {
            Column(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (site.agent.isCloudWorkspace()) {
                    Text(L10n.text("云端工作区的目录由 Cohub 管理。"))
                } else {
                    if (site.canBrowse) OutlinedButton(onClick = { browsing = true }, enabled = !saving) {
                        Text(L10n.text("选择文件夹"))
                    }
                    OutlinedTextField(
                        value = directory, onValueChange = { directory = it }, singleLine = true, enabled = !saving,
                        label = { Text(if (selected == null) L10n.text("绝对路径") else L10n.text("主目录")) },
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (selected != null) OutlinedTextField(
                        value = otherDirectories, onValueChange = { otherDirectories = it }, enabled = !saving,
                        label = { Text(L10n.text("其他目录（每行一个）")) }, minLines = 2, maxLines = 5,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                    if (selected == null) Button(enabled = directory.isNotBlank(), onClick = {
                        choose(site.destination().copy(cwd = directory.trim(), oneTimeDirectory = true))
                    }) { Text(L10n.text("使用此目录")) }
                    else Button(enabled = !saving && directory.isNotBlank(), onClick = {
                        val configured = site.project ?: return@Button
                        val primary = directory.trim()
                        val folders = otherDirectories.lineSequence().map(String::trim).filter(String::isNotEmpty).toList()
                        scope.launch {
                            saving = true
                            failure = null
                            try {
                                context.saveProject(site.device.peerId, site.agent.id, configured.project, configured.name, primary, folders)
                                finish()
                            } catch (error: CancellationException) {
                                throw error
                            } catch (error: Exception) {
                                failure = error.localizedMessage ?: L10n.text("无法保存项目目录，请重试。")
                            } finally {
                                saving = false
                            }
                        }
                    }) { Text(if (saving) L10n.text("保存中…") else L10n.text("保存")) }
                }
            }
        }
        if (agents.isEmpty()) item { Text(L10n.text("当前没有可用的执行目标"), Modifier.padding(16.dp)) }
    }
}
