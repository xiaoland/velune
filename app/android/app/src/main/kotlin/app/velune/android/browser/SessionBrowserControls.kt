package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ConversationBrowserGrouping
import app.velune.bindings.application.ConversationInitiatorFilter

internal data class SessionFilterChoice(
    val selection: DeviceBrowserChoice,
    val source: DeviceSummary,
    val harness: HarnessLabel? = null,
    val projectLabel: ProjectLabel? = null,
) {
    val device get() = source.name
}

internal fun projectFilterChoices(
    listings: List<Pair<DeviceSummary, DeviceListing>>,
    preferences: SessionBrowserPreferences,
): List<SessionFilterChoice> {
    val labels = browserProjectLabels(listings)
    return listings
        .filter { (device, _) -> preferences.device == null || preferences.device == device.peerId }
        .flatMap { (device, listing) ->
            listing.projects.keys.map { id ->
                val label = labels[device.peerId to id]
                SessionFilterChoice(
                    DeviceBrowserChoice(device.peerId, id, label?.name ?: listing.projectName(id)),
                    device, projectLabel = label,
                )
            }
        }.sortedWith(compareBy({ it.selection.label.lowercase() }, { it.projectLabel?.qualifier }, { it.device }, { it.selection.id }))
}

internal fun agentFilterChoices(
    listings: List<Pair<DeviceSummary, DeviceListing>>,
    preferences: SessionBrowserPreferences,
): List<SessionFilterChoice> = listings.filter { preferences.inProjectScope(it.first.peerId) }
    .flatMap { (device, listing) ->
        val requested = preferences.core(device.peerId)
        val actual = listing.browserPreferences
        if (actual != null && actual.project != requested.project) return@flatMap emptyList()
        val ids = listing.browserRuntimeIds ?: listing.conversations
            .filter { actual == null || it.group != null }.map { it.conversation.runtimeId }.distinct()
        val current = preferences.agent?.takeIf { it.peer == device.peerId }
        ids.map { id ->
            val harness = listing.harnessLabels[id]
            val name = harness?.name ?: current?.label?.takeIf { current.id == id } ?: id
            SessionFilterChoice(DeviceBrowserChoice(device.peerId, id, name), device, harness)
        }
    }.sortedWith(compareBy({ it.selection.label.lowercase() }, { it.device }, { it.selection.id }))

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SessionBrowserFilters(
    devices: List<DeviceSummary>,
    listings: List<Pair<DeviceSummary, DeviceListing>>,
    preferences: SessionBrowserPreferences,
    change: (SessionBrowserPreferences) -> Unit,
    deviceOnly: Boolean = false,
    selectedOnly: Boolean = false,
) {
    val catalog = remember(listings, L10n.language) { projectFilterChoices(listings, SessionBrowserPreferences()) }
    val projects = remember(catalog, preferences.device) {
        catalog.filter { preferences.device == null || it.selection.peer == preferences.device }
    }
    val agents = remember(listings, preferences) { agentFilterChoices(listings, preferences) }
    val selectedDevice = devices.find { it.peerId == preferences.device }
    val selectedIdentity = preferences.project
    val selectedChoice = catalog.find { it.selection.sameIdentity(selectedIdentity) }
    val selectedProject = selectedChoice?.projectLabel?.title ?: preferences.project?.label
        ?: L10n.text("无项目").takeIf { preferences.withoutProject }
    val projectDevice = selectedChoice?.takeIf { it.projectLabel?.showDevice == true }?.device
    val selectedAgent = preferences.agent?.let { current ->
        agents.find { it.selection.sameIdentity(current) }?.selection?.label ?: current.label
    }
    val spacing = LocalAppearance.current.spacingScale
    var projectPicker by rememberSaveable { mutableStateOf(false) }
    FlowRow(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp * spacing),
        horizontalArrangement = Arrangement.spacedBy(8.dp * spacing),
    ) {
        if (!selectedOnly || selectedDevice != null) BrowserFilterChip(
            L10n.text("设备"), selectedDevice?.name, { change(preferences.selectDevice(null)) }, overflow = TextOverflow.MiddleEllipsis,
        ) { dismiss ->
            FilterChoice(L10n.text("全部设备"), selectedDevice == null, choose = { change(preferences.selectDevice(null)); dismiss() })
            devices.forEach { device ->
                FilterChoice(
                    device.name, device.peerId == preferences.device, maxLines = Int.MAX_VALUE,
                    icon = { StatusDot(device.status.tone, size = 8.dp) },
                    choose = { change(preferences.selectDevice(device.peerId)); dismiss() },
                )
            }
        }
        if (!deviceOnly && (!selectedOnly || selectedProject != null)) BrowserFilterChip(
            L10n.text("项目"), selectedProject, { change(preferences.selectProject()) },
            onOpenPicker = if (projects.size > 8) ({ projectPicker = true }) else null,
            project = true, deviceQualifier = projectDevice,
        ) { dismiss ->
            ProjectFilterChoices(projects, preferences, selectedIdentity, change, dismiss)
        }
        if (!deviceOnly && (!selectedOnly || selectedAgent != null)) BrowserFilterChip(
            L10n.text("代理"), selectedAgent, { change(preferences.copy(agent = null)) },
        ) { dismiss ->
            FilterChoice(L10n.text("全部代理"), preferences.agent == null, choose = { change(preferences.copy(agent = null)); dismiss() })
            agents.forEach { option ->
                FilterChoice(
                    option.selection.label, option.selection.sameIdentity(preferences.agent),
                    detail = option.device.takeIf { devices.size > 1 && preferences.device == null },
                    icon = { HarnessBadge(option.harness, size = 24.dp, adjacentTitle = option.selection.label) },
                    choose = { change(preferences.copy(agent = option.selection)); dismiss() },
                )
            }
        }
        if (!deviceOnly && (!selectedOnly || preferences.initiator.chipLabel != null)) BrowserFilterChip(
            L10n.text("发起者"), preferences.initiator.chipLabel, { change(preferences.copy(initiator = ConversationInitiatorFilter.HUMAN)) },
        ) { dismiss ->
            initiatorChoices.forEach { choice ->
                FilterChoice(choice.label, preferences.initiator == choice, choose = { change(preferences.copy(initiator = choice)); dismiss() })
            }
        }
    }
    if (projectPicker) {
        SearchablePickerSheet(
            title = L10n.text("项目"), placeholder = L10n.text("搜索项目"), clear = L10n.text("清除项目搜索词"),
            dismiss = { projectPicker = false },
        ) { needle ->
            val options = projects.filter { option ->
                option.selection.label.contains(needle, ignoreCase = true) ||
                    option.projectLabel?.details()?.contains(needle, ignoreCase = true) == true ||
                    option.source.searchName.contains(needle, ignoreCase = true)
            }
            if (needle.isEmpty()) {
                item {
                    PickerRow(L10n.text("全部项目"), selectedProject == null) {
                        change(preferences.selectProject())
                        projectPicker = false
                    }
                }
                item {
                    PickerRow(L10n.text("无项目"), preferences.withoutProject) {
                        change(preferences.selectProject(unspecified = true))
                        projectPicker = false
                    }
                }
            }
            items(options, key = { it.selection.peer + "/" + it.selection.id }) { option ->
                PickerRow(
                    option.selection.label, option.selection.sameIdentity(selectedIdentity),
                    option.projectLabel?.details(option.device) ?: option.device,
                ) {
                    change(preferences.selectProject(option.selection))
                    projectPicker = false
                }
            }
            if (options.isEmpty() && needle.isNotEmpty()) item {
                Text(L10n.text("没有匹配的项目"), modifier = Modifier.padding(horizontal = 24.dp, vertical = 16.dp))
            }
        }
    }
}

private val initiatorChoices = listOf(
    ConversationInitiatorFilter.HUMAN, ConversationInitiatorFilter.ALL,
    ConversationInitiatorFilter.AGENT, ConversationInitiatorFilter.AUTOMATION,
)

private val ConversationInitiatorFilter.label: String
    get() = when (this) {
        ConversationInitiatorFilter.HUMAN -> L10n.text("我发起的")
        ConversationInitiatorFilter.ALL -> L10n.text("全部")
        ConversationInitiatorFilter.AGENT -> L10n.text("代理发起的")
        ConversationInitiatorFilter.AUTOMATION -> L10n.text("自动化")
    }

private val ConversationInitiatorFilter.chipLabel: String?
    get() = when (this) {
        ConversationInitiatorFilter.HUMAN -> null
        ConversationInitiatorFilter.ALL -> L10n.text("全部发起者")
        else -> label
    }

@Composable
private fun BrowserFilterChip(
    title: String,
    value: String?,
    clear: () -> Unit,
    onOpenPicker: (() -> Unit)? = null,
    project: Boolean = false,
    deviceQualifier: String? = null,
    overflow: TextOverflow = TextOverflow.Ellipsis,
    choices: @Composable (() -> Unit) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        FilterChip(
            selected = value != null,
            onClick = { if (onOpenPicker != null) onOpenPicker() else open = true },
            modifier = if (project && value != null) Modifier.widthIn(max = 200.dp) else Modifier,
            label = {
                if (project && value != null) ProjectChipLabel(value, deviceQualifier)
                else Text(value ?: title, maxLines = 1, overflow = overflow, modifier = Modifier.widthIn(max = 124.dp))
            },
            trailingIcon = {
                if (value == null) Icon(Icons.Filled.KeyboardArrowDown, null, Modifier.size(18.dp))
                else IconButton(onClick = clear, modifier = Modifier.size(32.dp)) {
                    Icon(Icons.Filled.Close, L10n.text("清除{value}筛选", title), Modifier.size(16.dp))
                }
            },
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            choices { open = false }
        }
    }
}

@Composable
private fun ProjectChipLabel(name: String, device: String?) {
    Column {
        Text(name, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (device != null) Text(device, style = MaterialTheme.typography.labelSmall, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
    }
}

@Composable
private fun ProjectFilterChoices(
    projects: List<SessionFilterChoice>,
    preferences: SessionBrowserPreferences,
    selectedIdentity: DeviceBrowserChoice?,
    change: (SessionBrowserPreferences) -> Unit,
    dismiss: () -> Unit,
) {
    FilterChoice(L10n.text("全部项目"), preferences.project == null && !preferences.withoutProject, choose = { change(preferences.selectProject()); dismiss() })
    FilterChoice(L10n.text("无项目"), preferences.withoutProject, choose = { change(preferences.selectProject(unspecified = true)); dismiss() })
    projects.forEach { option ->
        FilterChoice(
            option.selection.label, option.selection.sameIdentity(selectedIdentity),
            detail = option.projectLabel?.details(option.device) ?: option.device,
            choose = { change(preferences.selectProject(option.selection)); dismiss() },
        )
    }
}

@Composable
private fun FilterChoice(
    title: String,
    selected: Boolean,
    detail: String? = null,
    icon: (@Composable () -> Unit)? = null,
    maxLines: Int = 1,
    choose: () -> Unit,
) {
    DropdownMenuItem(
        text = {
            Column {
                Text(title, maxLines = maxLines, overflow = TextOverflow.Ellipsis)
                if (detail != null) Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 4, overflow = TextOverflow.Ellipsis)
            }
        },
        leadingIcon = icon,
        trailingIcon = if (selected) ({ Icon(Icons.Filled.Check, L10n.text("已选中")) }) else null,
        onClick = choose,
    )
}

private fun DeviceBrowserChoice.sameIdentity(other: DeviceBrowserChoice?) = peer == other?.peer && id == other.id

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SessionDisplaySheet(
    preferences: SessionBrowserPreferences,
    change: (SessionBrowserPreferences) -> Unit,
    close: () -> Unit,
) {
    ModalBottomSheet(onDismissRequest = close, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
            Text(L10n.text("列表显示"), style = MaterialTheme.typography.titleLarge, modifier = Modifier.padding(horizontal = 24.dp))
            DisplayOptions(L10n.text("分组"), preferences.grouping, listOf(
                ConversationBrowserGrouping.NONE to L10n.text("不分组"),
                ConversationBrowserGrouping.PROJECT to L10n.text("按项目"),
                ConversationBrowserGrouping.RUNTIME to L10n.text("按代理"),
                ConversationBrowserGrouping.STATUS to L10n.text("按状态"),
            )) { change(preferences.copy(grouping = it)) }
        }
    }
}

@Composable
private fun <T> DisplayOptions(title: String, selected: T, options: List<Pair<T, String>>, choose: (T) -> Unit) {
    Column(Modifier.fillMaxWidth().selectableGroup()) {
        Text(title, style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(start = 24.dp, top = 12.dp, bottom = 4.dp))
        options.forEach { (value, label) ->
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp)
                    .selectable(value == selected, role = Role.RadioButton) { choose(value) }
                    .padding(horizontal = 24.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                RadioButton(selected = value == selected, onClick = null)
                Text(label, style = MaterialTheme.typography.bodyLarge)
            }
        }
    }
}
