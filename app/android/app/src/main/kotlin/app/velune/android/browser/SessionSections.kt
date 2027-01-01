package app.velune.android

import app.velune.bindings.application.ConversationActivityFact
import app.velune.bindings.application.ConversationBrowserGrouping
import app.velune.bindings.application.ConversationGroup
import app.velune.bindings.application.ConversationGroupSignals
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationMenuAction
import app.velune.bindings.application.ConversationMenuBlock
import app.velune.bindings.application.ConversationMenuSurface
import app.velune.bindings.application.ConversationMenuProjects
import app.velune.bindings.application.ConversationMenuTarget
import app.velune.bindings.application.conversationMenuOperations
import app.velune.bindings.application.conversationMenuProjectDestinations
import app.velune.bindings.application.conversationMenuSections
import app.velune.bindings.application.conversationMenuShowsBlocked
import app.velune.bindings.application.ConversationOrganizationChange
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.ConversationStatusGroup
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle

internal val ConversationTitle.localizedText: String
    get() = if (this == ConversationTitle.Untitled) L10n.text("未命名会话") else displayText()

internal enum class SessionIndicator { WAITING, RUNNING, UNREAD, NONE }

data class SessionRow(
    val peer: String,
    val device: String,
    val listed: ListedConversation,
    val runtime: HarnessLabel?,
    val active: ConversationActivityFact?,
    val project: String?,
    val deviceNameAmbiguous: Boolean = false,
    val projectOptions: Map<String, String> = emptyMap(),
    val manageable: Boolean = true,
) {
    val key: String get() = peer + "/" + listed.conversation.runtimeId + "/" + listed.conversation.id + "/" + sessionGroupStableId(listed.group)
    val title: String get() = listed.conversation.title.localizedText
    internal val menuSurface get() = if (listed.archived) ConversationMenuSurface.ARCHIVED_ROW else ConversationMenuSurface.ROW
    val waiting: Boolean get() = active?.needsAttention == true
    val running: Boolean get() = active?.running == true
    internal val stoppableActivity get() = active?.takeIf { it.stopTarget != null }
    /** 行尾指示：运行中或等待回应优先于未读（与 Mac、iPad 一致）。 */
    internal val trailingIndicator: SessionIndicator
        get() = when {
            waiting -> SessionIndicator.WAITING
            running -> SessionIndicator.RUNNING
            listed.status == app.velune.bindings.application.ConversationActivityStatus.UNREAD -> SessionIndicator.UNREAD
            else -> SessionIndicator.NONE
        }
    internal val unreadStateDescription: String?
        get() = when {
            listed.status != app.velune.bindings.application.ConversationActivityStatus.UNREAD -> null
            running || waiting || listed.failed -> L10n.text("未读")
            else -> ConversationStatusGroup.REVIEW.title
        }
    fun target() = ConversationTarget.Existing(
        listed.conversation.runtimeId, listed.conversation.id, title, listed.nativeId.takeIf(String::isNotBlank),
        project = project,
        listedUnread = listed.unread,
        selectedStopTarget = stoppableActivity?.stopTarget,
        awaitingResponse = waiting,
        listedUpdate = listed.conversation.updatedAtUnixMs,
    )
}

internal fun sessionGroupStableId(group: ConversationGroupKey?): String = when (group) {
    null -> "ungrouped"
    ConversationGroupKey.All -> "all"
    ConversationGroupKey.Pinned -> "pinned"
    is ConversationGroupKey.Runtime -> "runtime:${group.runtimeId.length}:${group.runtimeId}"
    is ConversationGroupKey.Project -> "project:${group.path?.length ?: -1}:${group.path.orEmpty()}"
    is ConversationGroupKey.Status -> "status:${group.status.name}"
}

internal val attentionGroup = ConversationGroupKey.Status(ConversationStatusGroup.ATTENTION)
internal val reviewGroup = ConversationGroupKey.Status(ConversationStatusGroup.REVIEW)

private val ConversationStatusGroup.title: String
    get() = when (this) {
        ConversationStatusGroup.ATTENTION -> L10n.text("需处理")
        ConversationStatusGroup.RUNNING -> L10n.text("进行中")
        ConversationStatusGroup.REVIEW -> L10n.text("待验收")
        ConversationStatusGroup.IDLE -> L10n.text("已读")
    }

internal data class SessionGroupPage(val id: SessionGroupId, val group: ConversationGroup) {
    val remaining get() = (group.total - group.loaded).toLong()
}

internal data class SessionSection(
    val key: String,
    val title: String,
    val rows: List<SessionRow>,
    val pages: List<SessionGroupPage>,
    val foldable: Boolean = false,
    val agent: HarnessLabel? = null,
    val device: String? = null,
    val isProject: Boolean = false,
    val collapsed: Boolean = false,
    val expanding: Boolean = false,
    val projectQualifier: String? = null,
) {
    val total get() = if (pages.isEmpty()) rows.size.toLong() else pages.sumOf { it.group.total.toLong() }
    val remaining get() = pages.sumOf { it.remaining }

    val signals: ConversationGroupSignals?
        get() = pages.mapNotNull { it.group.signals }.reduceOrNull { a, b ->
            ConversationGroupSignals(a.waiting + b.waiting, a.running + b.running, a.failed + b.failed, a.unread + b.unread)
        }
}

internal fun sessionSections(
    listings: List<Pair<DeviceSummary, DeviceListing>>,
    folds: ((SessionGroupId) -> Boolean)? = null,
    manualOrder: Boolean = true,
): List<SessionSection> {
    val attention = mutableListOf<SessionRow>()
    val pinned = mutableListOf<SessionRow>()
    val recent = mutableListOf<SessionRow>()
    val attentionPages = mutableListOf<SessionGroupPage>()
    val pinnedPages = mutableListOf<SessionGroupPage>()
    val recentPages = mutableListOf<SessionGroupPage>()
    val groups = mutableListOf<SessionSection>()
    val projectLabels = browserProjectLabels(listings)
    val newest = Comparator<SessionRow> { left, right ->
        val stamp: (SessionRow) -> Long? = { it.listed.conversation.createdAtUnixMs }
        val a = stamp(left)
        val b = stamp(right)
        val time = when {
            a == null && b == null -> 0
            a == null -> 1
            b == null -> -1
            else -> b.compareTo(a)
        }
        if (time != 0) time
        else left.listed.conversation.id.compareTo(right.listed.conversation.id)
            .takeIf { it != 0 } ?: left.peer.compareTo(right.peer)
    }
    listings.forEach { (device, listing) ->
        val statusGrouping = listing.browserPreferences?.grouping == ConversationBrowserGrouping.STATUS
        fun projectLabel(path: String) = projectLabels[device.peerId to path]
        val projectOptions = listing.conversationProjects.keys.associateWith(listing::projectName)
        val rows = listing.conversations
            .filter { it.group != null }
            .map { listed ->
                val label = listed.project?.let(::projectLabel)
                SessionRow(
                    peer = device.peerId,
                    device = device.name,
                    deviceNameAmbiguous = device.name != device.searchName,
                    listed = listed,
                    runtime = listing.harnessLabels[listed.conversation.runtimeId],
                    active = listing.active[listed.conversation.id],
                    project = label?.title ?: listed.project?.let(listing::projectName),
                    projectOptions = projectOptions,
                    manageable = !listing.directoryDisconnected,
                )
            }
        val byGroup = rows.groupBy { it.listed.group }
        listing.groups.forEach { group ->
            val id = SessionGroupId(device.peerId, group.key)
            val members = byGroup[group.key].orEmpty()
            val page = SessionGroupPage(id, group)
            val folded = folds?.invoke(id) ?: group.collapsed
            fun groupSection(
                key: String, title: String, project: Boolean = false, agent: HarnessLabel? = null, qualifier: String? = null,
            ) = SessionSection(
                key = key, title = title, rows = if (folded) emptyList() else members, pages = listOf(page),
                foldable = true, agent = agent, device = device.name, isProject = project,
                collapsed = folded, expanding = !folded && group.collapsed,
                projectQualifier = qualifier,
            )
            when (val groupKey = group.key) {
                ConversationGroupKey.Pinned -> { pinned += members; pinnedPages += page }
                ConversationGroupKey.All -> { recent += members; recentPages += page }
                is ConversationGroupKey.Project -> {
                    val label = groupKey.path?.let(::projectLabel)
                    groups += groupSection(
                        "project/${device.peerId}/${groupKey.path.orEmpty()}",
                        group.name ?: label?.name ?: groupKey.path?.let(listing::projectName) ?: L10n.text("无项目"),
                        project = true, qualifier = label?.qualifier,
                    )
                }
                is ConversationGroupKey.Runtime -> {
                    val harness = listing.harnessLabels[groupKey.runtimeId]
                    groups += groupSection("agent/${device.peerId}/${groupKey.runtimeId}", harness?.name ?: groupKey.runtimeId, agent = harness)
                }
                is ConversationGroupKey.Status -> if (statusGrouping) {
                    groups += groupSection("status/${device.peerId}/${groupKey.status.name}", groupKey.status.title)
                } else if (groupKey == attentionGroup) {
                    attention += members
                    attentionPages += page
                }
            }
        }
    }
    return buildList {
        if (attention.isNotEmpty() || attentionPages.isNotEmpty()) add(SessionSection(
            "attention", L10n.text("待处理"), attention.sortedWith(newest), attentionPages,
        ))
        if (pinned.isNotEmpty() || pinnedPages.isNotEmpty()) {
            val order = if (manualOrder) compareBy<SessionRow> { it.listed.positions?.pinned ?: UInt.MAX_VALUE }.then(newest) else newest
            add(SessionSection("pinned", L10n.text("置顶"), pinned.sortedWith(order), pinnedPages))
        }
        if (recent.isNotEmpty() || recentPages.isNotEmpty()) add(SessionSection("recent", L10n.text("最近"), recent.sortedWith(newest), recentPages))
        addAll(groups.sortedWith(compareBy<SessionSection> {
            (it.pages.single().id.group as? ConversationGroupKey.Status)?.status?.ordinal ?: 0
        }.thenBy {
            (it.pages.single().id.group as? ConversationGroupKey.Project)?.let { project -> project.path == null } == true
        }.thenByDescending { it.pages.single().group.latestActivityUnixMs }))
    }
}

internal enum class SessionManagementAction(
    val command: ConversationMenuAction,
    private val source: String,
    val change: ConversationOrganizationChange? = null,
) {
    Stop(ConversationMenuAction.STOP, "停止"),
    Resume(ConversationMenuAction.RESUME, "继续"),
    Pin(ConversationMenuAction.PIN, "置顶", ConversationOrganizationChange.Pin),
    Unpin(ConversationMenuAction.UNPIN, "取消置顶", ConversationOrganizationChange.Unpin),
    Rename(ConversationMenuAction.RENAME, "重命名…"),
    MarkUnread(ConversationMenuAction.MARK_UNREAD, "标为未读", ConversationOrganizationChange.MarkUnread),
    MarkRead(ConversationMenuAction.MARK_READ, "标为已读", ConversationOrganizationChange.MarkRead),
    Archive(ConversationMenuAction.ARCHIVE, "归档", ConversationOrganizationChange.Archive),
    Unarchive(ConversationMenuAction.UNARCHIVE, "取消归档", ConversationOrganizationChange.Unarchive),
    MoveProject(ConversationMenuAction.MOVE_TO_PROJECT, "移到项目"),
    ResetProject(ConversationMenuAction.RESET_PROJECT, "移回工作目录所在项目", ConversationOrganizationChange.MoveToProject(null)),
    Delete(ConversationMenuAction.DELETE, "删除…"),
    CopyId(ConversationMenuAction.COPY_NATIVE_ID, "会话 ID"),
    CopyXurl(ConversationMenuAction.COPY_XURL, "xURL"),
    CopyDirectory(ConversationMenuAction.COPY_DIRECTORY, "工作目录"),
    Info(ConversationMenuAction.INFO, "会话信息");

    val label: String get() = L10n.text(source)
    val undo get() = Unarchive.takeIf { this == Archive }
}

internal fun SessionRow.copyValue(action: SessionManagementAction): String? = when (action) {
    SessionManagementAction.CopyId -> listed.nativeId.takeIf(String::isNotBlank)
    SessionManagementAction.CopyXurl -> listed.agentsUri
    SessionManagementAction.CopyDirectory -> listed.conversation.cwd
    else -> null
}

internal fun SessionRow.menuTarget(): ConversationMenuTarget {
    val summary = listed.conversation
    return ConversationMenuTarget(
        manageable = manageable, canRename = summary.canRename, cohub = runtime?.family == "cohub",
        deletable = summary.canDelete,
        activity = active.takeIf { manageable },
        companionAvailable = false, sideChatSupported = false, sideChatOpen = false,
        nested = summary.parentConversationId != null, project = listed.project,
        projectMoved = listed.moved,
        nativeId = listed.nativeId.isNotBlank(), xurl = listed.agentsUri != null, directory = summary.cwd != null,
        archived = listed.archived, pinned = listed.pinned, status = listed.status,
    )
}

internal fun SessionRow.menuOptions(): Map<ConversationMenuAction, String?> =
    conversationMenuOperations(listOf(menuTarget()), ConversationMenuProjects(projectOptions.keys.toList(), false))
        .filter { operation -> conversationMenuShowsBlocked(operation.action) || operation.blocked == null }
        .associate { operation ->
            operation.action to operation.blocked?.let {
                L10n.text(when (it) {
                    ConversationMenuBlock.ARCHIVE_UNAVAILABLE -> "请先处理待答事项或等待运行结束"
                    ConversationMenuBlock.STOP_UNAVAILABLE -> "当前没有可停止的回合"
                    ConversationMenuBlock.STOP_ELSEWHERE -> "会话正在其他位置运行，这里不能停止"
                    else -> "会话当前无法整理"
                })
            }
        }

internal fun SessionRow.menuProjectChoices(): Map<String, String> =
    conversationMenuProjectDestinations(listOf(listed.project), projectOptions.keys.toList())
        .associateWith(projectOptions::getValue)

internal fun SessionRow.menuCommands(): Set<ConversationMenuAction> = menuOptions().filterValues { it == null }.keys

internal fun SessionRow.managementActions(): List<SessionManagementAction> {
    val commands = conversationMenuSections(menuSurface, 1u, menuCommands().toList()).flatMap { it.actions }
    return commands.mapNotNull { command -> SessionManagementAction.entries.firstOrNull { it.command == command } }
}

internal fun DeviceListing.sessionRow(peer: String, device: String, listed: ListedConversation): SessionRow {
    val id = listed.conversation.id
    val fact = active[id]
    return SessionRow(
        peer, device, listed, harnessLabels[listed.conversation.runtimeId], fact,
        project = listed.project?.let(::projectName),
        projectOptions = conversationProjects.keys.associateWith(::projectName),
        manageable = !directoryDisconnected,
    )
}

internal fun ConversationSummary.browserReference(observed: Boolean = false) = ConversationReference(
    runtimeId, id, nativeReadState, displayedActivityUnixMs = updatedAtUnixMs.takeIf { observed && nativeReadState == null },
)
