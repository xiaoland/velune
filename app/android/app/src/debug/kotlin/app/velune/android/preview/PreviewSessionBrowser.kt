package app.velune.android.preview

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import app.velune.android.DeviceListing
import app.velune.android.SessionBrowserPreferences
import app.velune.android.SessionGroupId
import app.velune.android.SessionManagementAction
import app.velune.android.SessionRow
import app.velune.android.SessionsActions
import app.velune.android.SessionsContent
import app.velune.android.attentionGroup
import app.velune.android.loadedListInput
import app.velune.bindings.application.ConversationBrowserGrouping
import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationPositions
import app.velune.bindings.application.ProjectLibraryOperation
import app.velune.bindings.application.ProjectSessionAddress
import app.velune.bindings.application.ConversationSearch
import app.velune.bindings.application.SearchCoverage
import app.velune.bindings.application.SearchScope
import app.velune.bindings.application.ConversationActivityStatus
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.application.LoadedConversationSearch
import app.velune.bindings.conversation.ConversationTitle
import kotlinx.coroutines.delay

@Composable
internal fun PreviewSessionBrowser(
    gallery: PreviewGallery,
    manyProjects: Boolean = false,
    startArchived: Boolean = false,
    startWithStatus: Boolean = false,
    onlineOnly: Boolean = false,
) {
    val browser = remember { GallerySessionBrowser(manyProjects, startArchived, startWithStatus, onlineOnly) }
    val navigation = rememberSaveableStateHolder()
    val archived = browser.archived
    val close = { if (startArchived) gallery.back() else browser.archived = false }
    BackHandler(enabled = archived, onBack = close)
    navigation.SaveableStateProvider(archived) {
        val listings = browser.listings()
        SessionsContent(
            devices = listings.map { it.first },
            listings = listings,
            preferences = browser.preferences,
            archived = archived,
            failure = null,
            refreshing = false,
            search = browser::search,
            actions = SessionsActions(
                open = { peer, target ->
                    if (target is app.velune.android.ConversationTarget.Existing) gallery.openSession(peer, target)
                },
                refresh = {},
                preferences = { browser.preferences = it },
                archive = { browser.archived = true },
                scheduledTasks = { gallery.open("scheduled-tasks") },
                library = { gallery.open("library-devices") },
                back = close.takeIf { archived },
                loadMore = { browser.loadMore(it) },
                manage = { row, action, title -> browser.manage(row, action, title) },
                reorder = { _, operation -> browser.reorder(operation) },
                readInfo = { previewInfo(it) },
                devices = { gallery.open("devices") },
                add = { gallery.open("devices") },
                settings = { gallery.open("settings") },
                newSession = { gallery.open("new") },
            ),
        )
    }
}

private class GallerySessionBrowser(manyProjects: Boolean, startArchived: Boolean, startWithStatus: Boolean, onlineOnly: Boolean) {
    private val devices = when {
        startWithStatus -> listOf(PreviewFixtures.statusBrowserListing)
        onlineOnly -> PreviewFixtures.listings.take(2)
        else -> PreviewFixtures.listings
    }
    private val mac = PreviewFixtures.macPeer
    private val windows = PreviewFixtures.windowsPeer
    private val macProject = "/Users/demo/Development/velune"
    private val macWorktree = "/Users/demo/Development/.worktrees/velune/android-qa"
    private val windowsProject = "C:\\work\\velune"
    private val discoveredProject = "C:\\work\\release-tools"
    private val extra = if (manyProjects) (1..9).associate { "/Users/demo/Project-$it" to "项目 $it" } else emptyMap()
    var archived by mutableStateOf(startArchived)
    var preferences by mutableStateOf(if (startWithStatus) {
        SessionBrowserPreferences(grouping = ConversationBrowserGrouping.STATUS)
    } else {
        SessionBrowserPreferences()
    })
    private var active by mutableStateOf(devices.associate { (device, listing) -> device.peerId to listing.active })
    private val samples = if (startWithStatus) mapOf(mac to devices.single().second.conversations) else mapOf(
        mac to (devices[0].second.conversations.map { row -> if (row.project?.contains("velune") == true) row.copy(project = macProject) else row } +
            listOf(
                example("pinned-demo", "整理本周发布计划", "pi", macProject, 8, pinned = true, cwd = macWorktree),
                example("page-1", "核对日常版本的构建回执", "codex", macProject, 70),
                example("page-2", "更新交付文档", "codex", macProject, 88),
                example("page-3", "整理列表回归用例", "claude", macProject, 120),
                example("archive-1", "整理上月的回归记录", "codex", macProject, 700, archived = true),
                example("archive-2", "回顾同步延迟", "claude", macProject, 900, archived = true),
                example("archive-3", "试验旧版导航布局", "pi", null, 1000, archived = true),
            )),
        windows to (devices[1].second.conversations + listOf(
            example("win-list", "验证设置列表的键盘导航", "codex", windowsProject, 32),
            example("win-tools", "清理发行脚本参数", "claude", discoveredProject, 150),
        )),
    )
    private var rows by mutableStateOf(samples)
    private data class PageKey(val archived: Boolean, val id: SessionGroupId)
    private var loadedPages by mutableStateOf(emptyMap<PageKey, Int>())
    private var revision by mutableLongStateOf(1L)

    private fun example(
        id: String, title: String, agent: String, project: String?, minutes: Int,
        pinned: Boolean = false, archived: Boolean = false, cwd: String? = project,
    ) = ListedConversation(
        conversation = PreviewFixtures.summary(id, title, agent, cwd, minutes),
        nativeId = id,
        agentsUri = "agents://$agent/$id",
        pinned = pinned,
        unread = false,
        archived = archived,
        status = ConversationActivityStatus.READ,
        project = project,
        moved = false,
        failed = false,
        group = null,
    )

    private fun listing(peer: String): DeviceListing {
        val sample = devices.first { it.first.peerId == peer }.second
        val projects = when (peer) {
            mac -> mapOf(macProject to "velune", "/Users/demo/Writing/blog" to "博客") + extra
            windows -> mapOf(windowsProject to "velune", discoveredProject to "release-tools")
            else -> emptyMap()
        }
        val conversations = rows[peer].orEmpty()
        val projectMetadata = if (peer == mac) mapOf(macProject to
            app.velune.bindings.application.ConversationProject(
                path = macProject, primaryFolder = macProject,
                nativeRuntimeId = null, name = "velune", folders = emptyList(),
                worktrees = listOf(macWorktree), latestActivityUnixMs = null,
            ),
        ) else emptyMap()
        return sample.copy(
            conversations = conversations,
            projects = projects,
            projectNames = sample.projectNames + projects,
            conversationProjects = projectMetadata,
            active = active[peer].orEmpty(),
            directoryRevision = revision,
        )
    }

    fun listings() = devices.map { (device, _) ->
        val peer = device.peerId
        val listing = listing(peer)
        val intent = preferences.core(peer, archived)
        val input = listing.loadedListInput(listing.conversations)
        val projected = input.project(listing, intent, archived, LoadedConversationSearch.None, emptyList(), true)
        val available = if (intent.runtimeId == null) projected.conversations else
            input.project(listing, intent.copy(runtimeId = null), archived, LoadedConversationSearch.None, emptyList(), true).conversations
        val members = projected.conversations.groupBy { it.group }
        val visibleRows = mutableListOf<ListedConversation>()
        val groups = projected.groups.map { group ->
            val size = when {
                group.collapsed -> 0
                group.key == ConversationGroupKey.Pinned || group.key == attentionGroup -> group.loaded.toInt()
                else -> {
                    val initial = if (group.key == ConversationGroupKey.All && !archived) 5 else 2
                    val pages = loadedPages[PageKey(archived, SessionGroupId(peer, group.key))] ?: 0
                    (initial + pages * 2).coerceAtMost(group.loaded.toInt())
                }
            }
            visibleRows += members[group.key].orEmpty().take(size)
            group.copy(loaded = size.toUInt())
        }
        device to projected.copy(
            conversations = visibleRows,
            groups = groups,
            browserRuntimeIds = available.map { it.conversation.runtimeId }.distinct(),
        )
    }

    private val searchFailures = mutableMapOf<String, Int>()

    suspend fun search(peer: String, query: String, intent: ConversationBrowserPreferences): ConversationSearch {
        if (query == "wait-search") delay(10_000)
        if (query == "fail-search" && (searchFailures[peer] ?: 0) == 0) {
            searchFailures[peer] = 1
            error("预览搜索失败：读取会话索引时连接中断")
        }
        val listing = listing(peer)
        val projected = listing.loadedListInput(listing.conversations)
            .project(listing, intent, archived, LoadedConversationSearch.Query(query), emptyList(), true)
        val scope = if (archived) SearchScope.ARCHIVED else SearchScope.ACTIVE
        return ConversationSearch(projected.conversations, projected.groups, SearchCoverage.Complete(scope))
    }

    fun loadMore(id: SessionGroupId) {
        val key = PageKey(archived, id)
        loadedPages = loadedPages + (key to ((loadedPages[key] ?: 0) + 1))
        revision++
    }

    fun reorder(operation: ProjectLibraryOperation) {
        val order = operation as ProjectLibraryOperation.SetConversationOrder
        val ranks = order.ordered.mapIndexed { index, item -> item.session to index.toUInt() }.toMap()
        rows = rows.mapValues { (peer, items) ->
            items.map { item ->
                val address = ProjectSessionAddress(peer, item.conversation.runtimeId, item.conversation.id)
                val rank = ranks[address] ?: if (ranks.isEmpty()) null else return@map item
                val positions = item.positions ?: ConversationPositions(null, null, null)
                item.copy(positions = when (order.group) {
                    ConversationGroupKey.Pinned -> positions.copy(pinned = rank)
                    is ConversationGroupKey.Runtime -> positions.copy(runtime = rank)
                    is ConversationGroupKey.Project -> positions.copy(project = rank)
                    else -> error("Unsupported group")
                })
            }
        }
        revision++
    }

    fun manage(row: SessionRow, action: SessionManagementAction, title: String?) {
        if (action == SessionManagementAction.Delete) {
            rows = rows + (row.peer to rows.getValue(row.peer).filterNot { it.conversation.id == row.listed.conversation.id })
            revision++
            return
        }
        if (action == SessionManagementAction.Stop) {
            active = active + (row.peer to (active[row.peer].orEmpty() - row.listed.conversation.id))
        }
        if (action == SessionManagementAction.StopBackground) {
            val id = row.listed.conversation.id
            val facts = active[row.peer].orEmpty()
            val fact = facts[id]
            val remaining = if (fact?.ownRunning == true) {
                facts + (id to fact.copy(backgroundRunning = false, canStopBackground = false,
                    backgroundTasksRunning = false, subagentsRunning = false, backgroundKindUnknown = false))
            } else facts - id
            active = active + (row.peer to remaining)
        }
        rows = rows + (row.peer to rows.getValue(row.peer).map { item ->
            if (item.conversation.id != row.listed.conversation.id) item else item.applying(
                action, title, samples.getValue(row.peer).first { it.conversation.id == item.conversation.id }.project,
            )
        })
        revision++
    }
}

internal fun ListedConversation.applying(action: SessionManagementAction, title: String?, originalProject: String?) = when (action) {
    SessionManagementAction.Stop, SessionManagementAction.StopBackground, SessionManagementAction.Resume, SessionManagementAction.Delete, SessionManagementAction.CopyId,
    SessionManagementAction.CopyXurl, SessionManagementAction.CopyDirectory, SessionManagementAction.Info -> this
    SessionManagementAction.MoveProject -> copy(project = title, moved = true)
    SessionManagementAction.ResetProject ->
        copy(project = originalProject, moved = false)
    SessionManagementAction.Pin -> copy(pinned = true)
    SessionManagementAction.Unpin -> copy(pinned = false)
    SessionManagementAction.Rename -> copy(conversation = conversation.copy(title = ConversationTitle.Native(checkNotNull(title))))
    SessionManagementAction.MarkUnread -> copy(unread = true)
    SessionManagementAction.MarkRead -> copy(unread = false)
    SessionManagementAction.Archive -> copy(archived = true)
    SessionManagementAction.Unarchive -> copy(archived = false)
}
