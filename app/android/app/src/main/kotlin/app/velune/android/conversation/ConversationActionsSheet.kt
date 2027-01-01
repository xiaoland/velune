package app.velune.android

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material3.Badge
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ConversationMenuAction
import app.velune.bindings.application.ConversationMenuGroup
import app.velune.bindings.application.ConversationMenuSection

internal enum class ConversationMenuPage {
    More, Tools, Sharing, Manage, Customize, Info;

    val parent: ConversationMenuPage? get() = when (this) {
        More -> null
        Tools, Manage -> More
        Sharing, Customize, Info -> Tools
    }
}

private val quickOrder = listOf(
    ConversationMenuAction.RENAME, ConversationMenuAction.PIN, ConversationMenuAction.UNPIN,
    ConversationMenuAction.MARK_READ, ConversationMenuAction.MARK_UNREAD,
)

/** Keep the shared menu's order and eligibility. Only the compact presentation differs. */
internal class ConversationActionGroups(sections: List<ConversationMenuSection>) {
    val quick = quickOrder.filter { action -> sections.any { action in it.actions } }
    val destinations = sections.filter { it.group == ConversationMenuGroup.DETAILS }.flatMap { it.actions }
    val tools = sections.filter { it.group == ConversationMenuGroup.TOOLS }.flatMap { it.actions }
    val copies = sections.filter { it.group == ConversationMenuGroup.SHARING }.flatMap { it.actions }
    val management = sections.flatMap { it.actions }.filterNot {
        it in quick || it in destinations || it in tools || it in copies
    }
}

@Composable
internal fun ConversationActionsSheet(
    page: ConversationMenuPage,
    session: SessionPageCommands?,
    navigate: (ConversationMenuPage?) -> Unit,
    sections: List<ConversationMenuSection>,
    actions: Map<ConversationMenuAction, ConversationAction>,
    toolbar: ConversationToolbar,
    refresh: ConversationAction?,
    share: ConversationAction?,
    backgroundTasks: Int,
    unconfirmed: Boolean,
    choose: (ConversationAction) -> Unit,
) {
    val groups = remember(sections) { ConversationActionGroups(sections) }
    val history = rememberSaveableStateHolder()
    val back = page.parent?.let { parent -> { navigate(parent) } }
    ActionSheet(dismiss = { navigate(null) }, navigateUp = back) {
        history.SaveableStateProvider(page.name) {
            if (page == ConversationMenuPage.Info) {
                ConversationInfoPage(session, session?.row?.title, back)
                return@SaveableStateProvider
            }
            if (page == ConversationMenuPage.Customize) {
                ConversationToolbarEditor(toolbar, back)
                return@SaveableStateProvider
            }
            val heading = when (page) {
                ConversationMenuPage.Tools -> L10n.text("会话工具")
                ConversationMenuPage.Manage -> L10n.text("管理会话")
                ConversationMenuPage.Sharing -> L10n.text("复制与共享")
                else -> null
            }
            if (heading != null) SheetPageTitle(heading, back)
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom = 12.dp)) {
                @Composable
                fun command(key: ConversationMenuAction) {
                    val item = actions.getValue(key)
                    SheetActionRow(
                        item.title, item.icon, item.enabled, item.reason, opensPage = key == ConversationMenuAction.INFO,
                        trailing = when {
                            key == ConversationMenuAction.BACKGROUND_TASKS && backgroundTasks > 0 ->
                                { { Badge { Text(backgroundTasks.toString()) } } }
                            key == ConversationMenuAction.RETAINED_DRAFTS && unconfirmed -> { { Badge() } }
                            else -> null
                        },
                    ) {
                        if (key == ConversationMenuAction.INFO) navigate(ConversationMenuPage.Info) else choose(item)
                    }
                }
                when (page) {
                    ConversationMenuPage.More -> {
                        val quick = groups.quick.map(actions::getValue) + listOfNotNull(share)
                        if (quick.isNotEmpty()) {
                            QuickConversationActions(quick, choose)
                            HorizontalDivider()
                        }
                        groups.destinations.forEach { command(it) }
                        if (refresh != null) {
                            SheetActionRow(refresh.title, refresh.icon, refresh.enabled) { choose(refresh) }
                        }
                        if (groups.destinations.isNotEmpty() || refresh != null) HorizontalDivider()
                        SheetActionRow(
                            L10n.text("会话工具"), Icons.Outlined.Build, opensPage = true,
                            reason = if (unconfirmed) L10n.text("有发送结果待确认") else null,
                        ) { navigate(ConversationMenuPage.Tools) }
                        if (groups.management.isNotEmpty()) {
                            SheetActionRow(L10n.text("管理会话"), Icons.Outlined.Folder, opensPage = true) {
                                navigate(ConversationMenuPage.Manage)
                            }
                        }
                    }
                    ConversationMenuPage.Tools -> {
                        groups.tools.forEach { command(it) }
                        if (groups.copies.isNotEmpty()) {
                            SheetActionRow(L10n.text("复制与共享"), Icons.Outlined.ContentCopy, opensPage = true) {
                                navigate(ConversationMenuPage.Sharing)
                            }
                        }
                        if (groups.tools.isNotEmpty() || groups.copies.isNotEmpty()) HorizontalDivider()
                        SheetActionRow(L10n.text("自定义导航栏"), Icons.Outlined.Tune, opensPage = true) {
                            navigate(ConversationMenuPage.Customize)
                        }
                    }
                    ConversationMenuPage.Sharing -> {
                        groups.copies.forEach { command(it) }
                        if (share != null) SheetActionRow(L10n.text("分享会话链接"), share.icon) { choose(share) }
                    }
                    ConversationMenuPage.Manage -> {
                        groups.management.forEachIndexed { index, key ->
                            if (index > 0 && key == ConversationMenuAction.DELETE) HorizontalDivider()
                            command(key)
                        }
                    }
                    ConversationMenuPage.Customize, ConversationMenuPage.Info -> Unit
                }
            }
        }
    }
}

@Composable
private fun QuickConversationActions(actions: List<ConversationAction>, choose: (ConversationAction) -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, bottom = 12.dp),
        horizontalArrangement = Arrangement.SpaceEvenly,
    ) {
        actions.forEach { item ->
            Column(
                Modifier.weight(1f).clip(MaterialTheme.shapes.medium)
                    .clickable(enabled = item.enabled, role = Role.Button) { choose(item) }
                    .padding(vertical = 6.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Box(Modifier.size(42.dp).background(MaterialTheme.colorScheme.secondaryContainer, CircleShape),
                    contentAlignment = Alignment.Center) {
                    Icon(item.icon, null, Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSecondaryContainer)
                }
                Text(item.title.removeSuffix("…"), style = MaterialTheme.typography.labelMedium, textAlign = TextAlign.Center)
            }
        }
    }
}
