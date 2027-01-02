package app.velune.android

import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.outlined.Compress
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material.icons.outlined.SwapHoriz
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ConversationMenuAction
import app.velune.bindings.application.ConversationMenuSurface
import app.velune.bindings.application.ConversationPageMenuFacts
import app.velune.bindings.application.ComposerDraftSource
import app.velune.bindings.application.SessionInfo
import app.velune.bindings.application.conversationMenuSections
import app.velune.bindings.application.conversationPageMenuTools
import app.velune.bindings.conversation.ControlHandoff
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

internal enum class ConversationTool {
    OUTLINE, RETAINED_DRAFTS, FIND, ATTACHMENTS, INFO, BACKGROUND_TASKS, COLLABORATION,
}

internal class SessionPageCommands(
    val row: SessionRow,
    val previousInfo: (SessionRow) -> SessionInfo? = { null },
    val readInfo: suspend (SessionRow) -> SessionInfo? = { null },
    val infoChanges: (SessionRow) -> Flow<Unit> = { emptyFlow() },
    val execute: suspend (SessionRow, SessionManagementAction, String?) -> Unit,
)

internal data class ConversationMenuOwner(val peer: String?, val runtime: String?, val conversation: String?)

internal data class ConversationAction(
    val title: String,
    val icon: ImageVector,
    val enabled: Boolean = true,
    val reason: String? = null,
    val perform: () -> Unit,
)

@Composable
internal fun ConversationMenu(
    state: ConversationState,
    existing: Boolean,
    connected: Boolean,
    hasOutline: Boolean,
    hasAttachments: Boolean,
    turns: TurnActions,
    refresh: () -> Unit,
    refreshCompleted: Boolean,
    openProblems: (() -> Unit)?,
    show: (ConversationTool) -> Unit,
    owner: ConversationMenuOwner,
    session: SessionPageCommands? = null,
): Unit = key(owner) {
    var page by rememberSaveable { mutableStateOf<ConversationMenuPage?>(null) }
    val toolbar = rememberConversationToolbar()
    var pending by remember() { mutableStateOf<Pair<SessionPageCommands, SessionCommandDialog>?>(null) }
    var release by remember(state.ownerRequest) { mutableStateOf(false) }
    val takeover = state.takeoverRequest ?: state.takeoverPending?.takeIf { it == state.displayOwnerRequest }
    var takeoverConfirmation by remember(takeover) { mutableStateOf(false) }
    var failure by remember() { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val facts = ConversationPageMenuFacts(
        outline = hasOutline, retainedDrafts = state.composer.drafts.isNotEmpty(), loading = state.loading,
        existing = existing, attachments = hasAttachments, canCompact = state.controls.canCompact,
        canRelease = takeover != null || state.controls.controlHandoff == ControlHandoff.CAN_RELEASE, connected = connected,
        busy = state.busy || state.takeoverPending != null, problems = openProblems != null,
    )
    val tools = remember(facts) { conversationPageMenuTools(facts) }
    val options = remember(session?.row) { session?.row?.menuOptions().orEmpty() }
    val canRelease = tools.any { it.action == ConversationMenuAction.RELEASE_CONTROL && it.enabled }
    // Keying the scope revokes callbacks from a dismissed popup, including A → B → A.
    fun ownsMenu() = scope.coroutineContext.isActive
    val backgroundTaskCount = state.backgroundTasks.activeCount
    val hasUnconfirmedInput = state.composer.drafts.any { it.source == ComposerDraftSource.SUBMISSION_UNKNOWN }
    fun execute(commands: SessionPageCommands, action: SessionManagementAction, value: String?) {
        scope.launch {
            try {
                commands.execute(commands.row, action, value)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                failure = error.describe()
            }
        }
    }
    val candidates = buildMap {
        for (tool in tools) {
            fun shortcut(value: ConversationShortcut, onClick: () -> Unit) =
                ConversationAction(value.title, value.icon, tool.enabled, perform = onClick)
            val item = when (tool.action) {
                ConversationMenuAction.OUTLINE -> shortcut(ConversationShortcut.Outline) { show(ConversationTool.OUTLINE) }
                ConversationMenuAction.RETAINED_DRAFTS -> ConversationAction(
                    L10n.text("草稿"), Icons.Outlined.Description, tool.enabled,
                ) { show(ConversationTool.RETAINED_DRAFTS) }
                ConversationMenuAction.FIND -> shortcut(ConversationShortcut.Find) { show(ConversationTool.FIND) }
                ConversationMenuAction.ATTACHMENTS -> shortcut(ConversationShortcut.Attachments) { show(ConversationTool.ATTACHMENTS) }
                ConversationMenuAction.INFO -> shortcut(ConversationShortcut.Info) { show(ConversationTool.INFO) }
                ConversationMenuAction.BACKGROUND_TASKS -> shortcut(ConversationShortcut.BackgroundTasks) { show(ConversationTool.BACKGROUND_TASKS) }
                ConversationMenuAction.COLLABORATION -> shortcut(ConversationShortcut.Collaboration) { show(ConversationTool.COLLABORATION) }
                ConversationMenuAction.COMPACT -> ConversationAction(L10n.text("压缩上下文"), Icons.Outlined.Compress, tool.enabled, perform = turns.compact)
                ConversationMenuAction.RELEASE_CONTROL -> ConversationAction(
                    if (state.takeoverPending != null) L10n.text("正在接管…") else if (takeover != null) L10n.text("接管会话") else L10n.text("释放会话控制权…"),
                    Icons.Outlined.SwapHoriz, tool.enabled,
                ) {
                    if (takeover == null) release = true
                    else if (takeover.owner.takeover.confirmation != null) takeoverConfirmation = true
                    else turns.takeover(takeover)
                }
                ConversationMenuAction.PROBLEMS -> shortcut(ConversationShortcut.Problems, checkNotNull(openProblems))
                else -> error("Unsupported page tool ${tool.action}")
            }
            put(tool.action, item)
        }
        session?.let { commands ->
            val row = commands.row
            SessionManagementAction.entries.filter { it.command in options }.forEach { action ->
                val reason = options[action.command]
                put(action.command, ConversationAction(action.label, action.icon(), enabled = reason == null, reason = reason) {
                    val copy = row.copyValue(action)
                    val dialog = SessionCommandDialog.entries.firstOrNull { it.command == action }
                    when {
                        copy != null -> copyDiagnosticText(context, action.label, copy)
                        dialog != null -> pending = commands to dialog
                        else -> execute(commands, action, null)
                    }
                })
            }
        }
    }
    val reload = if (existing) ConversationAction(
        ConversationShortcut.Refresh.title, ConversationShortcut.Refresh.icon, !state.refreshing && connected, perform = refresh,
    ) else null
    val link = session?.row?.listed?.agentsUri?.takeIf { it.isNotBlank() && ConversationMenuAction.COPY_XURL in candidates }
    val share = link?.let { ConversationAction(L10n.text("分享"), Icons.Outlined.Share) { context.shareConversationLink(it) } }
    fun choose(action: ConversationAction) {
        if (ownsMenu() && action.enabled) {
            page = null
            action.perform()
        }
    }
    if (existing) toolbar.items.forEach { shortcut ->
        val item = if (shortcut == ConversationShortcut.Refresh) reload else candidates[shortcut.command]
        IconButton(onClick = { item?.let(::choose) }, enabled = item?.enabled == true) {
            when {
                shortcut == ConversationShortcut.Refresh && state.refreshing ->
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                shortcut == ConversationShortcut.Refresh && refreshCompleted ->
                    Icon(Icons.Filled.Check, contentDescription = L10n.text("已刷新"), tint = Tone.Positive.color())
                else -> Icon(shortcut.icon, contentDescription = shortcut.title)
            }
        }
    }
    if (candidates.isNotEmpty() || existing) {
        IconButton(onClick = { page = ConversationMenuPage.More }) {
            BadgedBox(badge = { if (hasUnconfirmedInput || backgroundTaskCount > 0) Badge() }) {
                val label = buildList {
                    add(L10n.text("更多会话操作"))
                    if (hasUnconfirmedInput) add(L10n.text("有发送结果待确认"))
                    if (backgroundTaskCount > 0) add(L10n.text("后台任务有 {value} 个运行中", backgroundTaskCount))
                }.joinToString(L10n.text("，"))
                Icon(Icons.Filled.MoreVert, contentDescription = label)
            }
        }
    }
    page?.let { current ->
        val single = session != null
        val sections = remember(single, candidates.keys) {
            conversationMenuSections(ConversationMenuSurface.PAGE, if (single) 1u else 0u, candidates.keys.toList())
        }
        ConversationActionsSheet(
            current, session, navigate = { page = it }, sections, candidates, toolbar, reload, share,
            backgroundTaskCount, hasUnconfirmedInput, choose = ::choose,
        )
    }
    pending?.let { (commands, dialog) ->
        SessionCommandConfirmation(commands.row, dialog, close = { pending = null }, submit = { value ->
            pending = null
            if (ownsMenu()) execute(commands, dialog.command, value)
        }) { title -> if (ownsMenu()) commands.execute(commands.row, dialog.command, title) }
    }
    if (takeoverConfirmation && takeover != null) TakeoverConfirmation(takeover, { takeoverConfirmation = false }) {
        takeoverConfirmation = false
        if (ownsMenu()) turns.takeover(takeover)
    }
    if (release) AlertDialog(
        onDismissRequest = { release = false },
        title = { Text(L10n.text("释放会话控制权？")) },
        text = { Text(state.conversation?.title?.localizedText.orEmpty()) },
        dismissButton = { TextButton(onClick = { release = false }) { Text(L10n.text("取消")) } },
        confirmButton = { TextButton(enabled = canRelease, onClick = {
            release = false
            if (canRelease && ownsMenu()) turns.setConversationHandoff(true)
        }) { Text(L10n.text("释放会话控制权")) } },
    )
    failure?.let { reason ->
        AlertDialog(
            onDismissRequest = { failure = null },
            title = { Text(L10n.text("无法完成操作")) },
            text = { Text(reason) },
            confirmButton = { TextButton(onClick = { failure = null }) { Text(L10n.text("关闭")) } },
        )
    }
}
