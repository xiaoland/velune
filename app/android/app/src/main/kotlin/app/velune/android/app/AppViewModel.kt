package app.velune.android

import android.app.Application
import android.os.SystemClock
import androidx.collection.LruCache
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.remote.PortForwardDirection
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import java.util.UUID

sealed interface Screen {
    data object Sessions : Screen
    data object Archived : Screen
    data object ScheduledTasks : Screen
    data object Library : Screen
    data object Devices : Screen
    data object Settings : Screen
    class AddDevice(initialInvitation: String? = null) : Screen {
        val draft = AddDeviceDraft(initialInvitation)
    }
    data object About : Screen
    data object Appearance : Screen
    data class NetworkSettings(val entry: NetworkPage = NetworkPage.Relays) : Screen
    class PortForwards(
        peer: String? = null,
        page: String? = null,
        initialFailure: String? = null,
    ) : Screen {
        // A message link can include a private fragment. Retain the draft only on this back stack.
        var selectedPeer by mutableStateOf(peer)
        var direction by mutableStateOf(PortForwardDirection.FORWARD)
        var target by mutableStateOf(page.orEmpty())
        var listen by mutableStateOf("")
        var failure by mutableStateOf(initialFailure)
        var retryingLink by mutableStateOf(page != null)
            private set

        fun suggestPeer(available: Set<String>) {
            // Never redirect an existing draft when the list of available devices changes.
            if (selectedPeer == null && target.isEmpty() && listen.isEmpty()) {
                selectedPeer = available.singleOrNull()
            }
        }

        fun started() {
            target = ""
            listen = ""
            failure = null
            retryingLink = false
        }
    }
    data class Telemetry(val peer: String? = null) : Screen
    data class Problems(val location: ProblemLocation? = null) : Screen
    data class Legal(val document: LegalDocument) : Screen
    class AgentUri(val address: String, val peer: String?) : Screen
    class Conversation(val peer: String, val model: ConversationModel) : Screen
}

internal class ScreenStack {
    var entries by mutableStateOf(listOf<Screen>(Screen.Sessions))
        private set
    val current get() = entries.last()

    fun push(screen: Screen) { entries = entries + screen }
    fun showPortManager() {
        val shown = current
        if (shown !is Screen.PortForwards || shown.retryingLink) push(Screen.PortForwards())
    }
    fun replace(screen: Screen) { entries = entries.dropLast(1) + screen }
    fun reset(vararg screens: Screen) { entries = listOf(Screen.Sessions, *screens) }
    fun back(): Boolean {
        if (entries.size == 1) return false
        entries = entries.dropLast(1)
        return true
    }
}

// A linked session keeps its ID as its execution runtime changes.
internal data class ConversationKey(val peer: String, val id: String)

internal fun ConversationTarget.keyOn(peer: String): ConversationKey? =
    (this as? ConversationTarget.Existing)?.let { ConversationKey(peer, it.conversationId) }

class AppViewModel(application: Application) : AndroidViewModel(application) {
    val startupFailure: String? get() = getApplication<VeluneAndroid>().initializationFailure
    val hub: DeviceHub? = if (startupFailure == null) (application as VeluneAndroid).hub else null
    internal val scheduledTasks by lazy { hub?.let { ScheduledTasksModel(it, viewModelScope) } }
    internal val library by lazy { hub?.let { LibraryModel(it, viewModelScope) } }
    val appearance = AppearancePreferences(application)
    internal val updates = AppUpdates.create(application, viewModelScope)
    private val newProjectTargets = application.getSharedPreferences("new-project-targets", Application.MODE_PRIVATE)
    private val newDeviceDraftIds = application.getSharedPreferences("new-device-draft-ids", Application.MODE_PRIVATE)
    private val newSessionDefaults = application.getSharedPreferences("new-session-defaults", Application.MODE_PRIVATE)
    internal val browsers by lazy { SessionBrowsers(checkNotNull(hub), viewModelScope) }
    private val browserStore = SessionBrowserPreferenceStore(application)
    private val savingConversations = mutableMapOf<ConversationKey, RecentConversation>()
    private val recent = LruCache<ConversationKey, RecentConversation>(3)
    private val inFlight = mutableStateMapOf<ConversationKey, RecentConversation>()
    private data class RecentConversation(
        val model: ConversationModel,
        val connection: ConversationConnectionId,
        val closedAt: Long,
    )

    internal fun pendingConversation(row: SessionRow): ConversationModel? {
        val entry = inFlight[ConversationKey(row.peer, row.listed.conversation.id)] ?: return null
        return entry.model.takeIf { entry.connection == connectedEpoch(row.peer) }
    }

    private fun retain(closed: Screen.Conversation) {
        val model = closed.model
        val key = model.target.keyOn(closed.peer) ?: return
        val connection = connectedEpoch(key.peer) ?: return
        val entry = RecentConversation(model, connection, SystemClock.elapsedRealtime())
        if (model.savingDraft) savingConversations[key] = entry
        val state = model.state.value
        if (!state.pendingOperation) {
            if (state.conversation != null && state.failure == null && !state.refreshing) recent.put(key, entry)
            return
        }
        // Eviction of a read cache must never create a second writer for a pending turn.
        inFlight[key] = entry
        viewModelScope.launch {
            model.state.first { !it.pendingOperation }
            if (inFlight[key] === entry) {
                inFlight.remove(key)
                if (connectedEpoch(key.peer) == connection) {
                    recent.put(key, entry.copy(closedAt = SystemClock.elapsedRealtime()))
                }
            }
        }
    }

    var launchIntentHandled = false
    private val navigation = ScreenStack()
    val stack: List<Screen> get() = navigation.entries
    val screen: Screen get() = navigation.current
    internal var browserPreferences by mutableStateOf(browserStore.read())
        private set

    internal fun setBrowserPreferences(value: SessionBrowserPreferences) {
        browserPreferences = value
        browserStore.save(value)
    }

    fun workspace(peer: String): DeviceWorkspace = browsers.active.workspace(peer)

    internal fun refreshScheduledTasks() {
        viewModelScope.launch { scheduledTasks?.refresh() }
    }

    internal fun refreshLibrary() {
        library?.requestManualRefresh()
    }

    fun push(screen: Screen) {
        navigation.push(screen)
        selectShownDevice()
    }

    fun showPortManager() {
        navigation.showPortManager()
        selectShownDevice()
    }

    fun openConversation(peer: String, target: ConversationTarget) {
        logLoad("conversation_open")
        val key = target.keyOn(peer)
        savingConversations.entries.removeAll { !it.value.model.savingDraft }
        val model = key?.let {
            val active = stack.filterIsInstance<Screen.Conversation>().lastOrNull { row ->
                row.model.target.keyOn(row.peer) == key
            }?.model
            val pending = inFlight.remove(key)
            val cached = recent.remove(key)
            val saving = savingConversations.remove(key)
            val connection = connectedEpoch(peer)
            val writer = (pending ?: saving)?.takeIf { it.connection == connection }
            active ?: writer?.model ?:
                cached?.takeIf {
                    it.connection == connection && it.model.target.runtimeId == target.runtimeId &&
                        target is ConversationTarget.Existing && target.canReopen(it.model.state.value, it.model.openedFrom) &&
                        SystemClock.elapsedRealtime() - it.closedAt <= 30_000L
                }?.model?.also {
                    it.composer.reopen()
                    logLoad("conversation_retained")
                }
        }
        if (model != null && (screen as? Screen.Conversation)?.model === model) return
        push(Screen.Conversation(peer, model ?: conversationModel(peer, target)))
    }

    private fun connectedEpoch(peer: String) = hub?.conversationConnectionId(peer)

    private fun conversationModel(peer: String, target: ConversationTarget, draft: String? = null) =
        ConversationModel(
            checkNotNull(hub), peer, target, viewModelScope, initialDraft = draft,
            onListChanged = workspace(peer)::invalidateList,
            onFirstSend = { destination ->
                destination.projectId?.let { id ->
                    newProjectTargets.edit().putString("$peer/$id", destination.runtimeId).apply()
                }
                if (newDeviceDraftIds.getString(peer, null) == destination.draftId.orEmpty()) {
                    newDeviceDraftIds.edit().remove(peer).apply()
                }
                if (peer == newSessionDefaults.getString("peer", null) &&
                    destination.draftId == newSessionDefaults.getString("draftId", null)
                ) {
                    newSessionDefaults.edit().remove("draftId").apply()
                }
            },
        )

    internal fun newSessionIn(group: SessionGroupId): ConversationTarget.New? {
        val listing = availableSessionDevices()[group.peer] ?: return null
        val enabled = listing.enabledHarnesses.map { it.id }
        val saved = newSessionDefaults.getString("runtimeId", null)
            ?.takeIf { it in enabled && newSessionDefaults.getString("peer", null) == group.peer }
        val draftId = newDeviceDraftIds.getString(group.peer, null)?.takeIf(String::isNotEmpty)
        return when (val key = group.group) {
            is ConversationGroupKey.Runtime -> key.runtimeId.takeIf { it in enabled }
                ?.let { ConversationTarget.New(it, cwd = null, draftId = draftId) }
            is ConversationGroupKey.Project -> {
                val path = key.path ?: return null
                val candidates = (listOfNotNull(saved) + enabled).distinct()
                candidates.firstNotNullOfOrNull { id ->
                    listing.workingDirectoryProjects[id].orEmpty().find { it.project == path }?.let { project ->
                        val cwd = project.directories.firstOrNull()
                        if (cwd == null && !project.canSelectProject) return@let null
                        ConversationTarget.New(id, cwd, draftId, project.project, project.name, project.canSelectProject)
                    }
                } ?: path.takeIf { it.startsWith("/") }?.let { folder ->
                    candidates.firstOrNull()?.let { ConversationTarget.New(it, folder, draftId) }
                }
            }
            else -> null
        }
    }

    internal fun openNewConversationIn(group: SessionGroupId) {
        if (screen != Screen.Sessions) return
        val target = newSessionIn(group) ?: return
        rememberNewSession(group.peer, target)
        openConversation(group.peer, target)
        (screen as? Screen.Conversation)?.model?.requestComposerFocus()
    }

    internal suspend fun markRead(rows: List<SessionRow>) {
        coroutineScope { rows.groupBy { it.peer }.map { (peer, owned) -> async { workspace(peer).markRead(owned) } }.awaitAll() }
    }

    fun openNewConversation() {
        if (screen != Screen.Sessions) return
        val devices = availableSessionDevices()
        val lastPeer = newSessionDefaults.getString("peer", null)
        val peer = lastPeer?.takeIf { it in devices } ?: devices.keys.firstOrNull() ?: return
        val listing = devices.getValue(peer)
        val savedHarness = newSessionDefaults.getString("runtimeId", null)?.takeIf { id ->
            peer == lastPeer && listing.enabledHarnesses.any { it.id == id }
        }
        val harness = savedHarness ?: listing.enabledHarnesses.first().id
        val cwd = if (savedHarness != null) newSessionDefaults.getString("cwd", null)
            else null
        val draftId = newDeviceDraftIds.getString(peer, null)?.takeIf(String::isNotEmpty)
            ?: newSessionDefaults.getString("draftId", null).takeIf { peer == lastPeer }
        val projectId = newSessionDefaults.getString("projectId", null).takeIf { savedHarness != null }
        val choice = listing.workingDirectoryProjects[harness].orEmpty().firstOrNull { it.project == projectId }
        val projectName = choice?.name ?: newSessionDefaults.getString("projectName", null).takeIf { projectId != null }
        val nativeProject = choice?.canSelectProject ?: (projectId != null && newSessionDefaults.getBoolean("nativeProject", false))
        val target = ConversationTarget.New(harness, if (nativeProject) null else cwd, draftId, projectId, projectName, nativeProject)
        rememberNewSession(peer, target)
        openConversation(peer, target)
        (screen as? Screen.Conversation)?.model?.requestComposerFocus()
    }

    fun changeNewSessionDestination(destination: NewConversationDestination): Boolean {
        val current = screen as? Screen.Conversation ?: return false
        val previous = current.model.retargetableNewSession() ?: return false
        val (peer, runtimeId, cwd) = destination
        val listing = availableSessionDevices()[peer] ?: return false
        if (listing.enabledHarnesses.none { it.id == runtimeId }) return false
        val projects = listing.workingDirectoryProjects[runtimeId].orEmpty()
        val project = projects.find { it.project == destination.projectId }
        if (destination.projectId != null) {
            if (project == null || project.canSelectProject != destination.nativeProject) return false
            if (!destination.nativeProject && cwd !in project.directories) return false
        } else if (cwd != null && !destination.oneTimeDirectory) return false
        if (peer == current.peer) {
            val next = destination.target(previous.draftId)
            current.model.updateNewSession(next)
            rememberNewSession(peer, next)
            return true
        }
        val input = current.model.state.value
        val savedDestination = newDeviceDraftIds.getString(peer, null)
        val draftId = if (savedDestination == null) UUID.randomUUID().toString() else savedDestination.ifEmpty { null }
        newDeviceDraftIds.edit()
            .putString(current.peer, previous.draftId.orEmpty())
            .putString(peer, draftId.orEmpty())
            .apply()
        val next = destination.target(draftId)
        current.model.pause()
        val model = conversationModel(peer, next, draft = input.composer.draft)
        navigation.replace(Screen.Conversation(peer, model))
        rememberNewSession(peer, next)
        return true
    }

    private fun availableSessionDevices(): Map<String, DeviceListing> {
        val snapshot = hub?.state?.value ?: return emptyMap()
        return snapshot.conversationContacts().mapNotNull { contact ->
            val listing = workspace(contact.peerId).listing.value
            val entry = deviceSummary(snapshot, contact, listing.path) to listing
            if (entry.canStartConversation()) contact.peerId to listing else null
        }.toMap()
    }

    private fun rememberNewSession(peer: String, target: ConversationTarget.New) {
        newSessionDefaults.edit()
            .putString("peer", peer)
            .putString("runtimeId", target.runtimeId)
            .putString("cwd", target.cwd)
            .putString("draftId", target.draftId)
            .putString("projectId", target.projectId)
            .putString("projectName", target.projectName)
            .putBoolean("nativeProject", target.nativeProject)
            .apply()
    }

    fun recentNewSessionAgent(peer: String, projectId: String): String? =
        newProjectTargets.getString("$peer/$projectId", null)

    suspend fun saveProjectDirectory(peer: String, runtimeId: String, projectId: String, name: String, primary: String, folders: List<String>) {
        val device = workspace(peer)
        device.saveProjectDirectory(runtimeId, projectId, name, primary, folders)
        val current = screen as? Screen.Conversation ?: return
        val draft = current.model.retargetableNewSession() ?: return
        if (current.peer != peer || draft.projectId != projectId || draft.nativeProject) return
        val project = device.listing.value.workingDirectoryProjects[draft.runtimeId].orEmpty()
            .find { it.project == projectId } ?: return
        val next = draft.copy(cwd = project.directories.firstOrNull(), projectId = project.project, projectName = project.name)
        current.model.updateNewSession(next)
        rememberNewSession(peer, next)
    }

    fun showDevice(peer: String) {
        logLoad("sessions_open")
        setBrowserPreferences(browserPreferences.selectDevice(peer))
        navigation.reset()
        selectShownDevice()
    }

    fun openAgentUri(address: String, peer: String? = null) {
        logLoad("agent_uri_open")
        if (screen is Screen.AgentUri) back()
        push(Screen.AgentUri(address, peer))
    }

    fun openPairingLink(address: String) = push(Screen.AddDevice(address))

    fun openResolvedAgentUri(peer: String, target: ConversationTarget) {
        back()
        openConversation(peer, target)
    }

    fun back(): Boolean {
        if (stack.size <= 1) return false
        (screen as? Screen.Conversation)?.let { closed ->
            closed.model.pause()
            if (stack.dropLast(1).none { it is Screen.Conversation && it.model === closed.model }) retain(closed)
        }
        navigation.back()
        if (screen == Screen.Sessions) logLoad("sessions_open")
        selectShownDevice()
        return true
    }

    fun showPaired(peer: String) {
        val address = stack.filterIsInstance<Screen.AgentUri>().lastOrNull()?.address
        val executable = hub?.state?.value?.conversationContacts()?.any { it.peerId == peer } == true
        when {
            !executable -> navigation.reset(Screen.Devices)
            address != null -> navigation.reset(Screen.AgentUri(address, peer))
            else -> navigation.reset()
        }
        selectShownDevice()
    }

    private fun selectShownDevice() {
        val peer = when (val shown = screen) {
            Screen.Sessions, Screen.Archived, Screen.ScheduledTasks, Screen.Library -> return
            is Screen.Conversation -> if (shown.model.target is ConversationTarget.New) return else shown.peer
            is Screen.AgentUri -> shown.peer
            is Screen.Problems -> shown.location?.peer
            else -> null
        }
        hub?.select(peer)
    }
}
