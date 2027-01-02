package app.velune.android

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.compose.material.icons.outlined.Restore
import androidx.compose.material.icons.outlined.Share
import androidx.compose.ui.platform.LocalContext
import app.velune.bindings.application.ConversationMenuAction
import app.velune.bindings.application.ConversationMenuGroup
import app.velune.bindings.application.conversationMenuSections
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Archive
import androidx.compose.material.icons.outlined.Drafts
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.MarkEmailUnread
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.PlayArrow
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material.icons.outlined.Stop
import androidx.compose.material.icons.outlined.Unarchive
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal fun Context.shareConversationLink(link: String) {
    val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link)
    try {
        startActivity(Intent.createChooser(send, null))
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(this, L10n.text("没有可用于分享的应用"), Toast.LENGTH_SHORT).show()
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SessionManagementSheet(
    row: SessionRow,
    actions: SessionsActions,
    close: () -> Unit,
    restore: (() -> Unit)? = null,
    choose: (SessionManagementAction) -> Unit,
) {
    val context = LocalContext.current
    val options = remember(row) { row.menuOptions() }
    val sections = remember(row, options) { conversationMenuSections(row.menuSurface, 1u, options.keys.toList() + ConversationMenuAction.INFO) }
    var submenu by rememberSaveable(row.key) { mutableStateOf<ConversationMenuGroup?>(null) }
    val rootScroll = rememberScrollState()
    val selected = submenu
    val back: (() -> Unit)? = if (selected == null) null else ({ submenu = null })
    ActionSheet(dismiss = close, navigateUp = back) {
        if (selected == ConversationMenuGroup.DETAILS) {
            SessionInfoPage(row.title, true, remember(row) { actions.infoChanges(row) }, { actions.readInfo(row) }, back, { actions.previousInfo(row) })
            return@ActionSheet
        }
        if (selected != null) {
            val section = sections.first { it.group == selected }
            SheetPageTitle(L10n.text(checkNotNull(section.submenuTitle)), back)
        }
        val scroll = if (selected == null) rootScroll else rememberScrollState()
        Column(Modifier.fillMaxWidth().verticalScroll(scroll).padding(bottom = 16.dp)) {
            if (selected == null) Column(Modifier.padding(start = 24.dp, end = 24.dp, bottom = 8.dp)) {
                Text(row.title, style = MaterialTheme.typography.titleLarge, maxLines = 3, overflow = TextOverflow.Ellipsis)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    row.project?.let { LocationMetadata(it, null, null, MaterialTheme.typography.bodyMedium) }
                    LocationMetadata(null, row.device, null, MaterialTheme.typography.bodyMedium, deviceFirst = row.deviceNameAmbiguous)
                }
            }
            sections.filter { selected == null || it.group == selected }.forEach { section ->
                if (selected == null && restore != null && section.group == ConversationMenuGroup.DESTRUCTIVE) {
                    SheetActionRow(L10n.text("恢复自动排序"), Icons.Outlined.Restore) { close(); restore() }
                }
                if (selected == null && section.dividerBefore) HorizontalDivider()
                val title = section.submenuTitle
                if (selected == null && title != null) {
                    SheetActionRow(L10n.text(title), section.group.icon(), opensPage = true) { submenu = section.group }
                } else {
                    section.actions.forEach { command ->
                        val action = SessionManagementAction.entries.first { it.command == command }
                        val reason = options[command]
                        val info = action == SessionManagementAction.Info
                        SheetActionRow(action.label, action.icon(), enabled = reason == null, reason = reason, opensPage = info) {
                            if (info) submenu = ConversationMenuGroup.DETAILS else choose(action)
                        }
                    }
                    if (section.group == ConversationMenuGroup.SHARING && ConversationMenuAction.COPY_XURL in section.actions) {
                        row.listed.agentsUri?.let { link ->
                            SheetActionRow(L10n.text("分享会话链接"), Icons.Outlined.Share) {
                                close()
                                context.shareConversationLink(link)
                            }
                        }
                    }
                }
            }
        }
    }
}

internal fun ConversationMenuGroup.icon() = when (this) {
    ConversationMenuGroup.SHARING -> Icons.Outlined.ContentCopy
    ConversationMenuGroup.DESTRUCTIVE -> Icons.Outlined.DeleteOutline
    else -> Icons.Outlined.Folder
}

internal fun SessionManagementAction.icon() = when (this) {
    SessionManagementAction.MoveProject, SessionManagementAction.ResetProject -> Icons.Outlined.Folder
    SessionManagementAction.Stop, SessionManagementAction.StopBackground -> Icons.Outlined.Stop
    SessionManagementAction.Resume -> Icons.Outlined.PlayArrow
    SessionManagementAction.Pin, SessionManagementAction.Unpin -> Icons.Outlined.PushPin
    SessionManagementAction.Rename -> Icons.Outlined.Edit
    SessionManagementAction.MarkRead -> Icons.Outlined.Drafts
    SessionManagementAction.MarkUnread -> Icons.Outlined.MarkEmailUnread
    SessionManagementAction.Archive -> Icons.Outlined.Archive
    SessionManagementAction.Unarchive -> Icons.Outlined.Unarchive
    SessionManagementAction.Delete -> Icons.Outlined.DeleteOutline
    SessionManagementAction.Info -> Icons.Outlined.Info
    SessionManagementAction.CopyId, SessionManagementAction.CopyXurl, SessionManagementAction.CopyDirectory -> Icons.Outlined.ContentCopy
}

internal enum class SessionCommandDialog(val command: SessionManagementAction) {
    Rename(SessionManagementAction.Rename), MoveProject(SessionManagementAction.MoveProject), Delete(SessionManagementAction.Delete),
    StopBackground(SessionManagementAction.StopBackground);
}

@Composable
internal fun SessionCommandConfirmation(
    row: SessionRow, dialog: SessionCommandDialog, close: () -> Unit, submit: (String?) -> Unit,
    rename: suspend (String) -> Unit,
) {
    when (dialog) {
        SessionCommandDialog.Rename -> SessionRenameDialog(row, close, rename)
        SessionCommandDialog.MoveProject -> AlertDialog(
            onDismissRequest = close,
            title = { Text(L10n.text("移到项目")) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    val choices = row.menuProjectChoices()
                    val counts = choices.values.groupingBy { it }.eachCount()
                    choices.entries.sortedWith(compareBy({ it.value }, { it.key })).forEach { (path, name) ->
                        val title = if (counts[name] == 1) name else L10n.text("{0}（{1}）", name, path)
                        TextButton(onClick = { submit(path) }) { Text(title) }
                    }
                }
            },
            confirmButton = { TextButton(onClick = close) { Text(L10n.text("取消")) } },
        )
        SessionCommandDialog.StopBackground -> AlertDialog(
            onDismissRequest = close,
            title = { Text(L10n.text("停止全部后台工作？")) },
            text = { Text(row.title) },
            confirmButton = { TextButton(onClick = { submit(null) }) { Text(L10n.text("停止")) } },
            dismissButton = { TextButton(onClick = close) { Text(L10n.text("取消")) } },
        )
        SessionCommandDialog.Delete -> AlertDialog(
            onDismissRequest = close,
            title = { Text(L10n.text("删除会话？")) },
            text = {
                Text(L10n.text("{0}（{1}）", row.title, row.device) + "\n\n" +
                    L10n.text("将永久删除这些会话及其在各代理中的关联会话数据。此操作无法撤销。"))
            },
            confirmButton = { TextButton(onClick = { submit(null) }) { Text(L10n.text("删除"), color = MaterialTheme.colorScheme.error) } },
            dismissButton = { TextButton(onClick = close) { Text(L10n.text("取消")) } },
        )
    }
}

@Composable
internal fun SessionRenameDialog(row: SessionRow, close: () -> Unit, rename: suspend (String) -> Unit) {
    var input by rememberSaveable(row.key, stateSaver = TextFieldValue.Saver) {
        mutableStateOf(TextFieldValue(row.title, TextRange(0, row.title.length)))
    }
    val requester = remember { FocusRequester() }
    val title = input.text.trim()
    val scope = rememberCoroutineScope()
    var saving by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<String?>(null) }
    val save = {
        if (!saving && title.isNotEmpty()) {
            saving = true
            failure = null
            scope.launch {
                try {
                    rename(title)
                    close()
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    failure = error.describe()
                } finally {
                    saving = false
                }
            }
        }
    }
    AlertDialog(
        onDismissRequest = { if (!saving) close() },
        title = { Text(L10n.text("重命名")) },
        text = {
            OutlinedTextField(
                value = input, onValueChange = { input = it; failure = null }, label = { Text(L10n.text("会话标题")) },
                readOnly = saving, isError = failure != null,
                supportingText = failure?.let { message -> { Text(message) } },
                singleLine = true, modifier = Modifier.fillMaxWidth().focusRequester(requester),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { save() }),
            )
        },
        confirmButton = { TextButton(onClick = save, enabled = !saving && title.isNotEmpty()) { Text(if (saving) L10n.text("正在保存") else L10n.text("保存")) } },
        dismissButton = { TextButton(onClick = close, enabled = !saving) { Text(L10n.text("取消")) } },
    )
    LaunchedEffect(requester) { requester.requestFocus() }
}
