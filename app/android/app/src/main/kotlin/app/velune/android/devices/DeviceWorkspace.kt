package app.velune.android

import android.os.SystemClock
import androidx.collection.LruCache
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.SessionInfo
import app.velune.bindings.application.UsageDisplay
import app.velune.bindings.application.OrganizationItemStatus
import app.velune.bindings.BindingException
import app.velune.bindings.VeluneApplication
import app.velune.bindings.application.HistoryFailure
import app.velune.bindings.application.ConversationListFailure
import app.velune.bindings.application.ConversationActivityFact
import app.velune.bindings.application.ConversationActivity
import app.velune.bindings.application.AgentHarnessBindingSummary
import app.velune.bindings.application.HarnessExecutableHealth
import app.velune.bindings.application.RuntimeInstance
import app.velune.bindings.application.RuntimeExecutionAvailability
import app.velune.bindings.application.RuntimeTypeDescriptor
import app.velune.bindings.application.ExecutableCandidate
import app.velune.bindings.application.ExecutableField
import app.velune.bindings.application.AgentHarnessCatalog
import app.velune.bindings.application.AgentHarnessInput
import app.velune.bindings.application.AgentRuntimeSummary
import app.velune.bindings.application.EnvironmentAuth
import app.velune.bindings.application.ConfigurationSnapshot
import app.velune.bindings.application.ConfirmedProjectLocation
import app.velune.bindings.application.ProjectLibraryEdit
import app.velune.bindings.application.ProjectLibraryOperation
import app.velune.bindings.application.ProjectLibraryResult
import app.velune.bindings.application.ProjectLocation
import app.velune.bindings.application.ProjectLocationInput
import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.ConversationGroup
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationListing
import app.velune.bindings.application.ConversationOrganizationChange
import app.velune.bindings.application.ConversationProject
import app.velune.bindings.application.ConversationSearch
import app.velune.bindings.application.IndexedDirectory
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.application.RuntimeEnvironmentKind
import app.velune.bindings.application.WorkingDirectoryProject
import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.remote.PathKind
import app.velune.bindings.remote.RemoteServiceSnapshot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import app.velune.bindings.application.DataTopic
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

private const val LIST_REFRESH_INTERVAL_MS = 30_000L

// The host returns its whole current window, including previously loaded pages.
internal fun DeviceListing.replacingPage(previous: DeviceListing, fromIndex: Boolean = false): DeviceListing = copy(
    active = previous.active,
    activityCursor = previous.activityCursor,
    checkingOrder = previous.checkingOrder,
    lastFinishedId = previous.lastFinishedId,
    harnesses = previous.harnesses,
    catalogFailure = previous.catalogFailure,
    catalogDisconnected = previous.catalogDisconnected,
    pageErrors = previous.pageErrors,
    directoryRevision = if (fromIndex) previous.directoryRevision else previous.directoryRevision + 1,
)

// An empty directory while the source is still scanning is not a deletion.
// Only a passive refresh can keep the current window, never a write or a filter change.
internal fun DeviceListing.refreshingHistory(previous: DeviceListing): DeviceListing {
    if (conversations.isNotEmpty() || groups.isNotEmpty() || historyFailures.isNotEmpty() || listFailures.isNotEmpty() ||
        previous.conversations.isEmpty() || browserPreferences == null || previous.browserPreferences != browserPreferences ||
        browserRuntimeIds != previous.browserRuntimeIds) return this
    return copy(conversations = previous.conversations, groups = previous.groups)
}

// A second poll with the same cursor carries no finished turns. Keep the last
// completion across that poll and across independent directory replacements.
internal fun DeviceListing.withActivity(activity: ConversationActivity): DeviceListing = copy(
    active = activity.sessions.associateBy { it.conversationId },
    activityCursor = activity.cursor,
    checkingOrder = false,
    lastFinishedId = if (activity.cursor == activityCursor) lastFinishedId else activity.finished.lastOrNull()?.conversationId,
)

data class DeviceListing(
    val conversations: List<ListedConversation> = emptyList(),
    val harnesses: List<HarnessLabel> = emptyList(),
    val catalogFailure: String? = null,
    val historyFailures: List<HistoryFailure> = emptyList(),
    val listFailures: List<ConversationListFailure> = emptyList(),
    val pageErrors: Map<ConversationGroupKey, String> = emptyMap(),
    val executableHealth: Map<String, HarnessExecutableHealth> = emptyMap(),
    val runtimes: List<RuntimeInstance> = emptyList(),
    val runtimeTypes: List<RuntimeTypeDescriptor> = emptyList(),
    val projectNames: Map<String, String> = emptyMap(),
    val workingDirectoryProjects: Map<String, List<WorkingDirectoryProject>> = emptyMap(),
    val active: Map<String, ConversationActivityFact> = emptyMap(),
    val loaded: Boolean = false,
    val directoryRevision: Long = 0,
    val failure: String? = null,
    val directoryDisconnected: Boolean = false,
    val catalogDisconnected: Boolean = false,
    val path: String? = null,
    val groups: List<ConversationGroup> = emptyList(),
    val projects: Map<String, String> = emptyMap(),
    val browserRuntimeIds: List<String>? = null,
    val browserPreferences: ConversationBrowserPreferences? = null,
    val conversationProjects: Map<String, ConversationProject> = emptyMap(),
    val usageDisplay: UsageDisplay = UsageDisplay.USED,
    val activityCursor: ULong? = null,
    val lastFinishedId: String? = null,
    val checkingOrder: Boolean = false,
) {
    val enabledHarnesses = harnesses.filter { it.enabled }
    val harnessLabels = harnesses.associateBy { it.id }

    internal fun needsOrderCheck(previousEndpoint: Long?, endpoint: Long?) =
        conversations.isNotEmpty() && (endpoint == null || previousEndpoint != endpoint)

    internal fun canShowRows(query: String) = !checkingOrder || query.isNotEmpty()

    internal fun listIssue(): DeviceStatus? {
        val issues = listFailures.filter { it.group == null }.map { it.diagnostic }
        if (issues.isEmpty()) return null
        fun name(id: String) = runtimes.firstOrNull { it.id == id }?.name ?: id
        val ids = issues.map { it.runtimeId }.distinct()
        val summary = if (ids.size == 1) L10n.text("无法读取「{value}」的会话历史", name(ids.single()))
                      else L10n.text("有 {value} 个代理的会话历史无法读取", ids.size)
        val detail = issues.map { "${name(it.runtimeId)}\n${L10n.diagnostic(it.failure.message)}" }.distinct()
        return DeviceStatus(summary, Tone.Negative, detail.joinToString("\n\n"))
    }

    internal fun pageIssue(group: ConversationGroupKey): String? =
        pageErrors[group] ?: listFailures.firstOrNull { it.group == group }
            ?.diagnostic?.failure?.message?.let(L10n::diagnostic)


    internal fun projectName(project: String): String =
        conversationProject(project)?.name ?: projectNames[project] ?: projects[project] ?: lastPathComponent(project)
}

internal fun RemoteServiceSnapshot.conversationContacts() =
    contacts.filter { it.hostsSessions && !it.paused && it.confirmation is ContactConfirmation.Confirmed }

internal fun Pair<DeviceSummary, DeviceListing>.canStartConversation() =
    first.status.tone == Tone.Positive && second.loaded && second.failure == null &&
        !second.directoryDisconnected && !second.catalogDisconnected && second.enabledHarnesses.isNotEmpty()

internal data class SessionListVersion(val connection: Long, val cursor: ULong)

internal suspend fun Flow<DeviceChanges>.followSessionList(
    onDisconnect: () -> Unit,
    readPage: suspend (SessionListVersion) -> Unit,
    readIndex: suspend (SessionListVersion) -> Boolean,
    readActivity: suspend (restored: Boolean) -> Unit,
) = coroutineScope {
    var previous: SessionListVersion? = null
    var directory: Job? = null
    var updates: Channel<SessionListVersion>? = null
    try {
        collect { notice ->
            if (notice.mode == ChangeFeedMode.DISCONNECTED) {
                directory?.cancel()
                previous = null
                onDisconnect()
                return@collect
            }
            if (notice.mode != ChangeFeedMode.PUSH || notice.list == null) return@collect
            val version = SessionListVersion(notice.connection, notice.list)
            if (version == previous) return@collect
            val restored = previous?.connection != version.connection
            previous = version
            if (restored) {
                directory?.cancel()
                val pending = Channel<SessionListVersion>(Channel.CONFLATED)
                updates = pending
                directory = launch {
                    readPage(version)
                    // 索引读取返回当前整页，期间的多次变化只需合并核对一次。
                    for (next in pending) if (!readIndex(next)) readPage(next)
                }
            } else {
                updates?.trySend(version)
            }
            // 待答和停止目标有单独的游标，不能排在其他来源的目录读取之后。
            readActivity(restored)
        }
    } finally {
        directory?.cancel()
    }
}

class DeviceWorkspace internal constructor(
    private val hub: DeviceHub,
    val peer: String,
    private val scope: CoroutineScope,
    private val list: SessionList,
) {
    private val archived get() = list.archived
    private val _listing = MutableStateFlow(DeviceListing())
    val listing: StateFlow<DeviceListing> = _listing.asStateFlow()
    private var polling: Job? = null
    private val listRefresh = Mutex()
    private val catalogRefresh = Mutex()
    private val wake = Channel<Unit>(Channel.CONFLATED)
    private data class BrowserRequest(val preferences: ConversationBrowserPreferences, val connectionEpoch: ULong?)
    private var requestedBrowser = BrowserRequest(SessionBrowserPreferences().core(peer, archived), null)
    private var appliedBrowser: BrowserRequest? = null
    private val activityLoaded get() = archived || listing.value.activityCursor != null
    private var lastListRead: Long? = null
    private var lastCatalogRead: Long? = null
    private var listGeneration = 0L
    private var catalogBasis: List<RuntimeInstance>? = null
    private var catalogAvailabilityBasis: Map<String, RuntimeExecutionAvailability>? = null

    private var pageVersion: SessionListVersion? = null
    private var orderEndpoint: Long? = null

    fun resume() {
        if (polling?.isActive == true) return
        // 后台期间端点已退出，旧的「已读」行可能已移到「运行中」。
        // 不额外请求目录。用恢复订阅时的活动读取确认位置，慢连接仍可浏览缓存。
        val page = listing.value
        val checkOrder = !archived && !hub.offline.value && page.needsOrderCheck(orderEndpoint, hub.endpointGeneration)
        _listing.update { it.copy(checkingOrder = checkOrder) }
        polling = scope.launch {
            if (checkOrder) launch {
                delay(SHOW_RECOVERY_AFTER_MS)
                _listing.update { it.copy(checkingOrder = false) }
            }
            if (!archived && listing.value.harnesses.isEmpty()) launch { refreshCatalog() }
            // 配置首屏筛选时就要用活动状态排序。第一次推送仍会核对这段时间内的变化。
            val firstActivity = if (!activityLoaded && !hub.offline.value) launch { readActivity() } else null
            launch { for (ignored in wake) refresh(forceRead = false) }
            hub.requests.listChanges(peer).followSessionList(
                onDisconnect = { _listing.update { it.copy(directoryDisconnected = true, checkingOrder = false) } },
                // 详情和列表共享订阅，返回时会重放当前目录版本。
                readPage = { version -> refresh(forceRead = false, version = version) },
                readIndex = ::readIndexedList,
            ) { restored ->
                if (!archived) coroutineScope {
                    // 目录和活动仍并发读取。首屏先等活动事实，
                    // 避免运行/待答状态随后改变分组和行标记。
                    val activity = launch {
                        firstActivity?.join()
                        readActivity()
                    }
                    if (restored && listing.value.directoryRevision == 0L) publishInitialPreview(activity)
                }
            }
        }
    }

    suspend fun ensureCatalog() {
        if (_listing.value.harnesses.isEmpty()) refreshCatalog()
    }

    fun invalidateList() {
        lastListRead = null
        listGeneration++
        wake.trySend(Unit)
    }

    fun configureBrowser(preferences: ConversationBrowserPreferences, connectionEpoch: ULong?) {
        val next = BrowserRequest(preferences, connectionEpoch ?: requestedBrowser.connectionEpoch)
        if (next == requestedBrowser) return
        val previous = requestedBrowser
        requestedBrowser = next
        if (previous.connectionEpoch != next.connectionEpoch || !previous.preferences.matchesIgnoringFolds(preferences)) {
            _listing.update { it.copy(pageErrors = emptyMap(), listFailures = emptyList()) }
            invalidateList()
        } else {
            wake.trySend(Unit)
        }
    }

    fun pause() {
        polling?.cancel()
        polling = null
    }

    private fun refreshDueIn(): Long =
        lastListRead?.let { (it + LIST_REFRESH_INTERVAL_MS - SystemClock.elapsedRealtime()).coerceAtLeast(0L) } ?: 0L

    suspend fun refresh(): Boolean = refresh(forceRead = true)

    suspend fun redetect(runtime: RuntimeInstance, field: ExecutableField): List<ExecutableCandidate> =
        hub.requests.read(peer, NativeOperation.CONFIGURATION_READ, activityKey = "redetect:${runtime.id}:$field") { it.redetectRuntimeExecutable(runtime, field) }

    suspend fun applyExecutable(runtime: RuntimeInstance, field: ExecutableField, candidate: ExecutableCandidate) {
        val key = if (field == ExecutableField.BINARY) "binary" else "nodeBinary"
        hub.requests.call(peer, NativeOperation.CONFIGURATION_WRITE) { app ->
            val saved = app.listAgentHarnesses().harnesses.first { it.id == runtime.id }
            val binding = saved.runtimeBinding as? AgentHarnessBindingSummary.Bound
            check(binding != null && saved.settings[key] == runtime.settings[key]) {
                L10n.text("运行时配置已改变，请刷新后重试")
            }
            app.upsertAgentHarness(AgentHarnessInput(
                id = saved.id, name = saved.name, enabled = saved.enabled, typeId = saved.typeId,
                gatewayId = saved.gatewayId, runtimeId = binding.runtimeId, home = binding.home,
                settings = saved.settings + (key to candidate.path), launch = null,
            ))
        }
        refresh()
    }

    /** Rewrites the directories of one runtime on a project-library entry; its other locations stay as they are. */
    suspend fun saveProjectDirectory(runtimeId: String, projectId: String, name: String, primary: String, folders: List<String>) {
        listRefresh.withLock {
            hub.requests.call(peer, NativeOperation.CONFIGURATION_WRITE) { app ->
                val confirmed = (listOf(primary) + folders).distinct().map { path ->
                    val result = app.manageProjectLibrary(ProjectLibraryOperation.ConfirmLocation(ProjectLocationInput.Directory(runtimeId, path)))
                    (result as ProjectLibraryResult.ConfirmedLocation).location
                }
                val library = (app.manageProjectLibrary(ProjectLibraryOperation.Read) as ProjectLibraryResult.Library).library
                val project = checkNotNull(library.projects.firstOrNull { it.id == projectId }) { L10n.text("无法保存项目目录，请重试。") }
                val sites = confirmed.mapNotNull { (it.location as? ProjectLocation.Directory)?.site }.toSet()
                val kept = project.locations.filter { (it as? ProjectLocation.Directory)?.site !in sites }
                    .map { ConfirmedProjectLocation(it, emptyList()) }
                app.manageProjectLibrary(ProjectLibraryOperation.Edit(
                    library.revision,
                    ProjectLibraryEdit.Edit(projectId, name, confirmed + kept, project.matchClues),
                ))
            }
            invalidateList()
        }
    }

    suspend fun search(query: String, intent: ConversationBrowserPreferences): ConversationSearch = listRefresh.withLock {
        prepareBrowser(requestedBrowser.copy(preferences = intent))
        browse(BrowserOperation.SEARCH) { it.searchConversations(query) }
    }

    suspend fun loadMore(group: ConversationGroupKey) = listRefresh.withLock {
        val request = requestedBrowser
        try {
            prepareBrowser(request)
            if (request !== requestedBrowser) return@withLock
            val page = browse(BrowserOperation.NEXT_PAGE) { it.loadMoreConversations(group) }
            if (request === requestedBrowser) {
                _listing.update { it.copy(pageErrors = it.pageErrors - group) }
                publishList(page, _listing.value.path)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (request === requestedBrowser) {
                _listing.update { it.copy(pageErrors = it.pageErrors + (group to error.describe())) }
            }
        }
    }

    private data class InfoKey(val connection: ConversationConnectionId, val runtime: String, val id: String)
    private val information = LruCache<InfoKey, SessionInfo>(8)

    internal fun previousInfo(row: SessionRow): SessionInfo? {
        val connection = hub.conversationConnectionId(peer) ?: return null
        val target = row.listed.conversation
        return information[InfoKey(connection, target.runtimeId, target.id)]
    }

    /** The host announces every state, usage, model or record change; nothing here polls. */
    internal fun sessionInfoChanges(): Flow<Unit> =
        hub.requests.dataChanges(peer, DataTopic.SESSION_INFO).map { }

    /** The paired host's own session info, assembled there; nothing is built from this device's copy. */
    internal suspend fun sessionInfo(runtime: String, id: String): SessionInfo {
        val connection = hub.conversationConnectionId(peer)
        logLoad("session_info_request")
        val info = hub.requests.read(peer, NativeOperation.CONVERSATION_READ, id, "session-info:$runtime") { it.sessionInfo(runtime, id) }
        currentCoroutineContext().ensureActive()
        if (connection != null && connection == hub.conversationConnectionId(peer)) {
            information.put(InfoKey(connection, runtime, id), info)
        }
        logLoad("session_info_received")
        return info
    }

    internal suspend fun menuRow(runtime: String, id: String, device: String): SessionRow? {
        val listed = browse(BrowserOperation.SEARCH) { it.findConversation(id) }
        return listed?.takeIf { it.conversation.runtimeId == runtime }?.let { _listing.value.sessionRow(peer, device, it) }
    }

    internal suspend fun manage(row: SessionRow, action: SessionManagementAction, value: String?) {
        val identity = row.listed.conversation
        check(row.peer == peer)
        information.evictAll()
        if (action == SessionManagementAction.Stop) {
            val observed = checkNotNull(row.stoppableActivity)
            val current = _listing.value.active[identity.id]
            check(current != null && current.stopTarget != null &&
                current.stopTarget == observed.stopTarget && current.contextRuntimeId == observed.contextRuntimeId) {
                L10n.text("会话当前无法整理")
            }
            hub.requests.stopConversation(peer, observed.contextRuntimeId, observed.conversationId, checkNotNull(observed.stopTarget))
            invalidateList()
            return
        }
        if (action == SessionManagementAction.StopBackground) {
            withManagementList {
                val current = requireMenuTarget(row, action)
                val fact = checkNotNull(current.active)
                hub.requests.call(peer, NativeOperation.CANCEL, fact.conversationId) {
                    it.stopSubAgents(fact.contextRuntimeId, fact.conversationId)
                }
                invalidateList()
            }
            return
        }
        if (action == SessionManagementAction.Resume) {
            withManagementList {
                val current = requireMenuTarget(row, action)
                val conversation = current.listed.conversation
                hub.requests.call(peer, NativeOperation.SEND, conversation.id) {
                    it.resumeTurn(conversation.runtimeId, conversation.id, null, null, null)
                }
                invalidateList()
            }
            return
        }
        withManagementList {
            val current = requireMenuTarget(row, action)
            applyManagement { application ->
                when (action) {
                    SessionManagementAction.Rename ->
                        application.renameConversation(identity.runtimeId, identity.id, checkNotNull(value)).managementFeedback()
                    SessionManagementAction.Delete ->
                        application.deleteConversation(identity.runtimeId, identity.id).managementFeedback()
                    else -> {
                        val change = if (action == SessionManagementAction.MoveProject) {
                            check(value in current.menuProjectChoices())
                            ConversationOrganizationChange.MoveToProject(checkNotNull(value))
                        } else checkNotNull(action.change)
                        val observed = action == SessionManagementAction.MarkRead
                        application.organizeConversations(listOf(identity.browserReference(observed)), change)
                            .managementFeedback()
                    }
                }
            }
        }
    }

    private suspend fun requireMenuTarget(row: SessionRow, action: SessionManagementAction): SessionRow {
        val identity = row.listed.conversation
        val current = menuRow(identity.runtimeId, identity.id, row.device)
        check(current != null && action.command in current.menuCommands()) { L10n.text("会话当前无法整理") }
        return current
    }

    internal suspend fun reorder(operation: ProjectLibraryOperation) = withManagementList {
        browse(BrowserOperation.MANAGE) { it.manageProjectLibrary(operation) }
        invalidateList()
    }

    internal suspend fun markRead(rows: List<SessionRow>) = withManagementList {
        applyManagement { application ->
            application.organizeConversations(
                rows.map { it.listed.conversation.browserReference(observed = true) },
                ConversationOrganizationChange.MarkRead,
            ).managementFeedback()
        }
    }

    private suspend fun withManagementList(body: suspend () -> Unit) {
        try {
            listRefresh.withLock {
                prepareBrowser(requestedBrowser)
                body()
            }
        } catch (error: BindingException.Diagnostic) {
            if (error.failureClass == FailureClass.STALE) invalidateList()
            throw error
        }
    }

    private suspend fun applyManagement(body: (VeluneApplication) -> ConversationManagementFeedback) {
        val feedback = browse(BrowserOperation.MANAGE, body = body)
        feedback.snapshot?.let { publishList(it, _listing.value.path) }
        if (feedback.issues.isNotEmpty()) {
            invalidateList()
            throw IllegalStateException(feedback.issues.joinToString("\n"))
        }
    }

    internal suspend fun acknowledgeDisplayedRead(reference: ConversationReference, visitStarted: Long) = scope.async {
        listRefresh.withLock {
            prepareBrowser(requestedBrowser)
            val receipt = hub.requests.markDisplayedRead(peer, list, reference, visitStarted)
            val status = receipt.items.firstOrNull()?.status
            check(status != OrganizationItemStatus.NotAttempted) { L10n.text("此会话尚未处理") }
            status?.managementFailure()?.let { return@withLock it }
            when (val listing = receipt.listing) {
                is ConversationListing.Refreshed -> publishList(listing.snapshot, _listing.value.path)
                is ConversationListing.Failed -> invalidateList()
                ConversationListing.NotAttempted -> Unit
            }
            null
        }
    }.await()

    private suspend fun <T> browse(operation: BrowserOperation, listResult: ((T) -> ConfigurationSnapshot?)? = null, body: (VeluneApplication) -> T): T =
        hub.requests.browse(peer, list, operation, listResult, body)

    private suspend fun prepareBrowser(request: BrowserRequest): ConfigurationSnapshot? {
        if (request == appliedBrowser) return null
        val previous = appliedBrowser
        val initializeArchive = archived && (previous == null || request.connectionEpoch != previous.connectionEpoch)
        val expanded = previous?.preferences?.collapsed.orEmpty() - request.preferences.collapsed.toSet()
        val projected = browse(BrowserOperation.CONFIGURE) { application ->
            val page = application.setConversationBrowserPreferences(request.preferences)
            if (initializeArchive) page else page.conversationGroups
                .filter { it.key in expanded && it.loaded == 0u && it.total > 0u }
                .fold(page) { _, group -> application.loadMoreConversations(group.key) }
        }
        val result = if (initializeArchive) {
            browse(BrowserOperation.LIST, listResult = { it }) { it.showArchivedConversations(true) }
        } else projected
        appliedBrowser = request
        return result
    }

    private suspend fun publishInitialPreview(activity: Job) {
        val revision = listing.value.directoryRevision
        val request = requestedBrowser
        try {
            val (directory, path) = browse(BrowserOperation.DIRECTORY) {
                it.readIndexedConversationDirectory() to path(it)
            }
            val preview = directory.visibleSnapshot() ?: return
            activity.join()
            if (requestedBrowser == request && listing.value.directoryRevision == revision) {
                publishList(preview, path, fromIndex = true)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
        }
    }

    private suspend fun readIndexedList(version: SessionListVersion): Boolean = listRefresh.withLock {
        val request = requestedBrowser
        try {
            prepareBrowser(request)
            val (directory, path) = browse(BrowserOperation.DIRECTORY) { application ->
                application.readIndexedConversationDirectory() to path(application)
            }
            val list = directory.visibleSnapshot() ?: return@withLock false
            currentCoroutineContext().ensureActive()
            if (requestedBrowser !== request || !list.conversationBrowserPreferences.matchesIgnoringFolds(request.preferences)) {
                return@withLock false
            }
            logLoad("sessions_indexed_directory_received")
            publishList(list, path)
            pageVersion = version.takeIf { directory is IndexedDirectory.Complete && !list.historyPending }
            if (list.runtimeInstances != catalogBasis || list.runtimeAvailability != catalogAvailabilityBasis) {
                refreshCatalog(list.runtimeInstances, list.runtimeAvailability, force = true)
            }
            true
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            false
        }
    }

    private suspend fun refresh(forceRead: Boolean, version: SessionListVersion? = null): Boolean = listRefresh.withLock {
        val force = forceRead || version != null && version != pageVersion
        val browser = requestedBrowser
        val previous = appliedBrowser
        // Applying a filter on the host (including during search) does not mean
        // the phone has received a page for that filter.
        val fromCache = !force && browser.connectionEpoch == previous?.connectionEpoch &&
            refreshDueIn() > 0L && listing.value.hasPageFor(browser.preferences)
        if (fromCache && browser == previous) {
            return@withLock if (_listing.value.harnesses.isEmpty() || _listing.value.catalogFailure != null || _listing.value.catalogDisconnected) {
                refreshCatalog()
            } else {
                true
            }
        }
        if (!fromCache) lastListRead = null
        val generation = listGeneration
        val (list, path) = try {
            val projected = prepareBrowser(browser)
            if (browser !== requestedBrowser) return@withLock false
            if (projected != null && (fromCache || !force && activityLoaded && !projected.historyPending)) {
                projected to _listing.value.path
            } else {
                if (projected != null && activityLoaded && projected.conversationGroups.isNotEmpty() && !archived &&
                    _listing.value.conversations.isEmpty()) {
                    publishList(projected, _listing.value.path, fromIndex = true)
                }
                browse(BrowserOperation.LIST, listResult = { it.first }) { application ->
                    logLoad("sessions_list_request")
                    application.list().also { logLoad("sessions_list_reply") } to path(application)
                }
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            val disconnected = error.isInterruptedRead()
            logLoad(if (disconnected) "sessions_list_interrupted" else "sessions_list_failed")
            _listing.update { it.copy(loaded = true, directoryDisconnected = disconnected, failure = error.describe().takeUnless { disconnected }) }
            return@withLock false
        }
        if (browser !== requestedBrowser) return@withLock false
        currentCoroutineContext().ensureActive()
        val scanning = version != null && list.historyPending && listGeneration == generation
        publishList(list, path, refreshingHistory = scanning)
        if (!fromCache && listGeneration == generation && !list.historyPending) {
            lastListRead = SystemClock.elapsedRealtime()
            pageVersion = version
        }
        refreshCatalog(list.runtimeInstances, list.runtimeAvailability, force = force)
    }

    private fun publishList(
        list: ConfigurationSnapshot,
        path: String?,
        fromIndex: Boolean = false,
        refreshingHistory: Boolean = false,
    ) {
        if (!list.conversationBrowserPreferences.matchesIgnoringFolds(requestedBrowser.preferences)) return
        // 首次目录可能先于活动读取完成。它已在当前前台展示，往返详情无需再隐藏。
        if (listing.value.conversations.isEmpty()) orderEndpoint = hub.endpointGeneration
        val page = listing(list).copy(path = path)
        _listing.update { previous ->
            val incoming = if (refreshingHistory) page.refreshingHistory(previous) else page
            incoming.replacingPage(previous, fromIndex)
        }
    }

    private suspend fun refreshCatalog(
        basis: List<RuntimeInstance>? = null,
        availability: Map<String, RuntimeExecutionAvailability>? = null,
        force: Boolean = false,
    ): Boolean = catalogRefresh.withLock {
        if (!force && lastCatalogRead?.let { SystemClock.elapsedRealtime() - it < LIST_REFRESH_INTERVAL_MS } == true) {
            return@withLock true
        }
        try {
            // 代理与运行环境按 ID 关联。两个读取独立，只在两份都成功后发布可用选项。
            val harnesses = coroutineScope {
                val environments = async {
                    hub.requests.read(peer, NativeOperation.CONFIGURATION_READ, activityKey = "agent-runtimes") { it.listAgentRuntimes() }
                }
                val catalog = hub.requests.read(peer, NativeOperation.CONFIGURATION_READ, activityKey = "agent-harnesses") { it.listAgentHarnesses() }
                catalog.labels(environments.await())
            }
            lastCatalogRead = SystemClock.elapsedRealtime()
            if (basis != null) catalogBasis = basis
            if (availability != null) catalogAvailabilityBasis = availability
            _listing.update { it.copy(harnesses = harnesses, catalogFailure = null, catalogDisconnected = false) }
            true
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            lastCatalogRead = null
            val disconnected = error.isInterruptedRead()
            _listing.update { it.copy(catalogDisconnected = disconnected, catalogFailure = error.describe().takeUnless { disconnected }) }
            false
        }
    }

    private suspend fun readActivity() {
        try {
            val activity = hub.requests.read(peer, NativeOperation.READ) {
                logLoad("sessions_activity_request")
                it.conversationActivity(listing.value.activityCursor ?: 0uL)
            }
            currentCoroutineContext().ensureActive()
            orderEndpoint = hub.endpointGeneration
            _listing.update { it.withActivity(activity) }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            _listing.update { it.copy(checkingOrder = false) }
        }
    }

    private fun path(application: VeluneApplication): String? {
        val path = runCatching { application.connectionStatus() }.getOrNull()?.paths?.firstOrNull { it.selected } ?: return null
        val kind = when (path.kind) {
            PathKind.DIRECT -> {
                logLoad("sessions_path_direct")
                L10n.text("直连")
            }
            PathKind.RELAY -> {
                logLoad("sessions_path_relay")
                L10n.text("中继")
            }
            PathKind.OTHER -> return null
        }
        return "$kind ${path.rttMicroseconds / 1_000uL} ms"
    }

    private fun listing(list: ConfigurationSnapshot): DeviceListing {
        val browserProjects = list.conversationProjects.sortedByDescending { it.latestActivityUnixMs ?: Long.MIN_VALUE }
        return DeviceListing(
            historyFailures = list.historyFailures,
            listFailures = list.listFailures,
            executableHealth = list.harnessExecutableHealth.orEmpty(),
            runtimes = list.runtimeInstances,
            runtimeTypes = list.runtimeTypes,
            conversations = list.conversations.filter { it.archived == archived && it.conversation.parentConversationId == null },
            projectNames = browserProjects.mapNotNull { project -> project.name?.let { project.path to it } }.toMap(),
            workingDirectoryProjects = list.workingDirectoryProjects,
            loaded = true,
            groups = list.conversationGroups,
            projects = browserProjectNames(browserProjects, list.conversations),
            browserRuntimeIds = list.browserRuntimeIds,
            browserPreferences = list.conversationBrowserPreferences,
            conversationProjects = browserProjects.associateBy { it.path },
            usageDisplay = list.deviceUsageDisplay ?: list.usageDisplay,
        )
    }
}

internal fun browserProjectNames(
    projects: List<ConversationProject>,
    conversations: List<ListedConversation>,
): Map<String, String> = buildMap {
    projects.forEach { put(it.path, it.name ?: lastPathComponent(it.path)) }
    conversations.mapNotNull { it.project }.forEach { putIfAbsent(it, lastPathComponent(it)) }
}

internal fun DeviceListing.hasPageFor(request: ConversationBrowserPreferences): Boolean =
    loaded && !directoryDisconnected && failure == null && browserPreferences?.matchesIgnoringFolds(request) == true &&
        listFailures.isEmpty() &&
        groups.none { !it.collapsed && it.total > 0u && it.loaded == 0u }

private fun IndexedDirectory.visibleSnapshot(): ConfigurationSnapshot? = when (this) {
    is IndexedDirectory.Complete -> snapshot
    is IndexedDirectory.Partial -> snapshot.takeIf { it.conversations.isNotEmpty() }
    is IndexedDirectory.Unknown -> null
}

private fun AgentHarnessCatalog.labels(environments: List<AgentRuntimeSummary>): List<HarnessLabel> {
    val runtimes = environments.associateBy { it.id }
    val types = harnessTypes.associateBy { it.id }
    return harnesses.map { harness ->
        val binding = harness.runtimeBinding as? AgentHarnessBindingSummary.Bound
        val environment = binding?.let { runtimes[it.runtimeId] }
        val type = types[harness.typeId]
        HarnessLabel(
            id = harness.id,
            name = harness.name,
            family = type?.familyId,
            enabled = harness.executionEnabled,
            agentEnabled = harness.enabled,
            environment = environment?.displayName() ?: "运行环境未知",
            permissionLabels = type?.permissionModes.orEmpty().associate { it.id to it.label },
            customEnvironmentName = environment?.takeUnless { it.kind == RuntimeEnvironmentKind.LOCAL && it.builtIn }?.name,
        )
    }
}

private fun AgentRuntimeSummary.displayName(): String {
    val type = when (kind) {
        RuntimeEnvironmentKind.LOCAL -> return if (builtIn) "被控设备本机" else name
        RuntimeEnvironmentKind.SSH -> "SSH"
        RuntimeEnvironmentKind.CLAUDE_CAGE -> "Claude Cage"
        RuntimeEnvironmentKind.CLOUDFLARE_SANDBOX -> "Cloudflare Sandbox"
        RuntimeEnvironmentKind.COHUB_RUNTIME -> return name
    }
    val label = L10n.text("{0}（{1}）", name, type)
    return when (val auth = auth) {
        is EnvironmentAuth.Unavailable -> L10n.text("{0}：{1}", label, L10n.diagnostic(auth.cause.message))
        else -> label
    }
}
