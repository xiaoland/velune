package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.MonitorHeart
import androidx.compose.material.icons.outlined.Palette
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp

internal enum class SettingsDestination(val label: String, val screen: Screen) {
    Appearance("外观与显示", Screen.Appearance),
    Connection("连接设置", Screen.NetworkSettings()),
    Devices("设备", Screen.Devices),
    Telemetry("遥测", Screen.Telemetry()),
    Problems("问题记录", Screen.Problems()),
    About("关于", Screen.About),
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsScreen(open: (Screen) -> Unit, back: () -> Unit) {
    @Composable
    fun entry(destination: SettingsDestination, icon: ImageVector, detail: String? = null) {
        SettingsLink(L10n.text(destination.label), detail, icon) { open(destination.screen) }
    }

    Scaffold(topBar = {
        TopAppBar(
            title = { Text(L10n.text("设置")) },
            navigationIcon = {
                IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回")) }
            },
        )
    }) { padding ->
        Column(
            Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp * LocalAppearance.current.spacingScale),
        ) {
            SettingsGroup(L10n.text("本机")) {
                entry(SettingsDestination.Appearance, Icons.Outlined.Palette, L10n.text("语言、字号与显示密度"))
                SettingsDivider()
                ConversationToolbarSettings()
            }
            SettingsGroup(L10n.text("远程控制")) {
                entry(SettingsDestination.Devices, Icons.Outlined.Devices, L10n.text("配对与管理设备"))
                SettingsDivider()
                entry(SettingsDestination.Connection, Icons.Outlined.Dns, L10n.text("中继、访问凭据与连接诊断"))
            }
            SettingsGroup(L10n.text("诊断")) {
                entry(SettingsDestination.Problems, Icons.Outlined.ErrorOutline)
                SettingsDivider()
                entry(SettingsDestination.Telemetry, Icons.Outlined.MonitorHeart)
            }
            SettingsGroup { entry(SettingsDestination.About, Icons.Outlined.Info) }
        }
    }
}

@Composable
internal fun SettingsGroup(title: String? = null, content: @Composable ColumnScope.() -> Unit) {
    Column {
        if (title != null) SectionHeader(title)
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = MaterialTheme.shapes.large,
            color = MaterialTheme.colorScheme.surfaceContainerLow,
        ) { Column(content = content) }
    }
}

@Composable
internal fun SettingsDivider(inset: Int = 56) {
    HorizontalDivider(Modifier.padding(start = inset.dp, end = 16.dp), color = MaterialTheme.colorScheme.outlineVariant)
}

@Composable
internal fun SettingsLink(
    label: String,
    detail: String? = null,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    busy: Boolean = false,
    onClick: () -> Unit,
) {
    ListItem(
        headlineContent = { Text(label) },
        supportingContent = detail?.let { { Text(it) } },
        leadingContent = icon?.let { { Icon(it, contentDescription = null, tint = MaterialTheme.colorScheme.primary) } },
        trailingContent = {
            if (busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            else Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null)
        },
        colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        modifier = Modifier.clickable(enabled = enabled, role = Role.Button, onClick = onClick),
    )
}

@Composable
internal fun <T> SettingsChoice(
    label: String,
    options: List<T>,
    selected: T,
    title: (T) -> String,
    enabled: Boolean = true,
    onSelect: (T) -> Unit,
) {
    var choosing by remember { mutableStateOf(false) }
    ListItem(
        headlineContent = { Text(label) },
        supportingContent = { Text(title(selected)) },
        trailingContent = { Icon(Icons.Filled.ArrowDropDown, contentDescription = null) },
        colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        modifier = Modifier.clickable(enabled = enabled, role = Role.Button) { choosing = true },
    )
    if (choosing) AlertDialog(
        onDismissRequest = { choosing = false },
        title = { Text(label) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()).selectableGroup()) {
                options.forEach { option ->
                    val checked = option == selected
                    ListItem(
                        headlineContent = { Text(title(option)) },
                        leadingContent = { RadioButton(selected = checked, onClick = null, enabled = enabled) },
                        colors = ListItemDefaults.colors(containerColor = androidx.compose.ui.graphics.Color.Transparent),
                        modifier = Modifier.selectable(checked, enabled, Role.RadioButton) {
                            choosing = false
                            if (!checked) onSelect(option)
                        },
                    )
                }
            }
        },
        confirmButton = { TextButton(onClick = { choosing = false }) { Text(L10n.text("取消")) } },
    )
}
