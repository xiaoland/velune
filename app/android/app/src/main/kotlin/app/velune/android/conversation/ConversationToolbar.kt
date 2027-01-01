package app.velune.android

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.FormatListBulleted
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Group
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ConversationMenuAction

internal enum class ConversationShortcut(val command: ConversationMenuAction?, private val source: String) {
    Outline(ConversationMenuAction.OUTLINE, "大纲"),
    Collaboration(ConversationMenuAction.COLLABORATION, "代理协作"),
    BackgroundTasks(ConversationMenuAction.BACKGROUND_TASKS, "后台任务"),
    Refresh(null, "刷新会话"),
    Find(ConversationMenuAction.FIND, "在会话中查找"),
    Attachments(ConversationMenuAction.ATTACHMENTS, "聊天附件"),
    Info(ConversationMenuAction.INFO, "会话信息"),
    Problems(ConversationMenuAction.PROBLEMS, "问题与诊断");

    val title: String get() = L10n.text(source)
    val icon: ImageVector get() = when (this) {
        Outline -> Icons.AutoMirrored.Outlined.FormatListBulleted
        Collaboration -> Icons.Outlined.Group
        BackgroundTasks -> Icons.Outlined.Terminal
        Refresh -> Icons.Outlined.Refresh
        Find -> Icons.Outlined.Search
        Attachments -> Icons.Outlined.AttachFile
        Info -> Icons.Outlined.Info
        Problems -> Icons.Outlined.ErrorOutline
    }
}

internal const val ShortcutLimit = 3
internal val DefaultShortcuts = listOf(ConversationShortcut.Outline)

internal fun decodeShortcuts(stored: String?): List<ConversationShortcut> =
    stored?.split(',')?.mapNotNull { key -> ConversationShortcut.entries.find { it.name == key } }
        ?.distinct()?.take(ShortcutLimit) ?: DefaultShortcuts

internal fun List<ConversationShortcut>.moveShortcut(index: Int, offset: Int): List<ConversationShortcut> {
    val target = index + offset
    if (index !in indices || target !in indices) return this
    return toMutableList().apply { add(target, removeAt(index)) }
}

/** One ordered list per installation. An empty list is an explicit choice. */
internal class ConversationToolbar(private val preferences: SharedPreferences) {
    private val key = "shortcuts"
    private fun read() = decodeShortcuts(preferences.getString(key, null))
    var items by mutableStateOf(read())
        private set

    val listener = SharedPreferences.OnSharedPreferenceChangeListener { _, changed ->
        if (changed == key) items = read()
    }

    fun update(shortcuts: List<ConversationShortcut>) {
        val selected = shortcuts.distinct().take(ShortcutLimit)
        items = selected
        preferences.edit().putString(key, selected.joinToString(",") { it.name }).apply()
    }
}

@Composable
internal fun rememberConversationToolbar(): ConversationToolbar {
    val context = LocalContext.current.applicationContext
    val preferences = remember(context) { context.getSharedPreferences("velune-conversation-toolbar", Context.MODE_PRIVATE) }
    val toolbar = remember(preferences) { ConversationToolbar(preferences) }
    DisposableEffect(toolbar) {
        preferences.registerOnSharedPreferenceChangeListener(toolbar.listener)
        onDispose { preferences.unregisterOnSharedPreferenceChangeListener(toolbar.listener) }
    }
    return toolbar
}

@Composable
internal fun ConversationToolbarEditor(toolbar: ConversationToolbar, back: (() -> Unit)? = null) {
    val selected = toolbar.items
    SheetPageTitle(L10n.text("自定义导航栏"), back) {
        TextButton(onClick = { toolbar.update(DefaultShortcuts) }, enabled = selected != DefaultShortcuts) {
            Text(L10n.text("恢复默认"))
        }
    }
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
        Text(
            L10n.text("已显示 {0}/{1}", selected.size, ShortcutLimit),
            Modifier.padding(start = 16.dp, top = 8.dp, bottom = 4.dp),
            style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary,
        )
        SelectedTools(selected, toolbar::update)
        HorizontalDivider(Modifier.padding(vertical = 8.dp))
        val room = selected.size < ShortcutLimit
        Text(
            if (room) L10n.text("可添加") else L10n.text("已达上限，移除一项后可添加其他工具"),
            Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
            style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        ConversationShortcut.entries.filterNot { it in selected }.forEach { shortcut ->
            SheetActionRow(shortcut.title, shortcut.icon, enabled = room, trailing = { Icon(Icons.Filled.Add, null) }) {
                toolbar.update(selected + shortcut)
            }
        }
    }
}

@Composable
internal fun ConversationToolbarSettings() {
    val toolbar = rememberConversationToolbar()
    var editing by rememberSaveable { mutableStateOf(false) }
    val names = toolbar.items.joinToString(L10n.text("、")) { it.title }
    SettingsLink(L10n.text("会话导航栏"), names.ifEmpty { L10n.text("仅显示更多操作") }, Icons.Outlined.Tune) { editing = true }
    if (editing) ActionSheet(dismiss = { editing = false }) { ConversationToolbarEditor(toolbar) }
}

@Composable
private fun SelectedTools(selected: List<ConversationShortcut>, update: (List<ConversationShortcut>) -> Unit) {
    val order = rememberHandleOrder(selected.map { it.name }) { from, to, _ ->
        update(selected.moveShortcut(from, to - from))
    }
    selected.forEachIndexed { i, shortcut ->
        key(shortcut) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).then(order.row(i))
                    .padding(start = 16.dp, end = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(shortcut.icon, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(shortcut.title, Modifier.weight(1f).padding(start = 16.dp))
                order.Grip(i, shortcut.title)
                IconButton(onClick = { update(selected - shortcut) }) {
                    Icon(Icons.Filled.Remove, L10n.text("移除{value}", shortcut.title))
                }
            }
        }
    }
}
