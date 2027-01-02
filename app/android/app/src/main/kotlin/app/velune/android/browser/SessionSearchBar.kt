package app.velune.android

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.outlined.Sort
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.Archive
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Inventory2
import androidx.compose.material.icons.outlined.Outbox
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.semantics.contentDescription
import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationSearch

internal data class DeviceSearch(
    val matches: ConversationSearch?,
    val intent: ConversationBrowserPreferences?,
    val failure: String? = null,
    val disconnected: Boolean = false,
)

@Composable
internal fun OverflowMenu(devicesReady: Boolean, actions: SessionsActions, listOptions: (() -> Unit)?) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { open = true }) { Icon(Icons.Filled.MoreVert, contentDescription = L10n.text("更多")) }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            @Composable
            fun entry(title: String, icon: ImageVector, enabled: Boolean = true, run: () -> Unit) {
                DropdownMenuItem(
                    text = { Text(title) },
                    leadingIcon = { Icon(icon, contentDescription = null) },
                    enabled = enabled,
                    onClick = { open = false; run() },
                )
            }
            listOptions?.let { entry(L10n.text("列表显示"), Icons.AutoMirrored.Outlined.Sort, run = it) }
            actions.archive?.let { entry(L10n.text("已归档"), Icons.Outlined.Archive, devicesReady, it) }
            if (listOptions != null || actions.archive != null) HorizontalDivider()
            actions.outbox?.let {
                val label = if (actions.outboxCount == 0) L10n.text("待执行操作") else L10n.text("待执行操作（{value}）", actions.outboxCount)
                entry(label, Icons.Outlined.Outbox, run = it)
            }
            actions.scheduledTasks?.let { entry(L10n.text("定时任务"), Icons.Outlined.Schedule, run = it) }
            actions.library?.let { entry(L10n.text("资源库"), Icons.Outlined.Inventory2, run = it) }
            entry(L10n.text("设备"), Icons.Outlined.Devices, devicesReady, actions.devices)
            entry(L10n.text("设置"), Icons.Outlined.Settings, run = actions.settings)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SearchBar(query: String, change: (String) -> Unit, focusOnOpen: Boolean, close: () -> Unit) {
    val focus = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    LaunchedEffect(Unit) { if (focusOnOpen) focus.requestFocus() }
    TopAppBar(
        navigationIcon = { IconButton(onClick = close) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("结束搜索")) } },
        title = {
            TextField(
                value = query, onValueChange = change, placeholder = { Text(L10n.text("搜索会话")) }, singleLine = true,
                modifier = Modifier.fillMaxWidth().focusRequester(focus),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { focusManager.clearFocus() }),
                colors = TextFieldDefaults.colors(
                    focusedContainerColor = Color.Transparent, unfocusedContainerColor = Color.Transparent,
                    focusedIndicatorColor = Color.Transparent, unfocusedIndicatorColor = Color.Transparent,
                ),
            )
        },
        actions = { if (query.isNotEmpty()) IconButton(onClick = { change(""); focus.requestFocus() }) { Icon(Icons.Filled.Close, contentDescription = L10n.text("清除搜索词")) } },
    )
}
