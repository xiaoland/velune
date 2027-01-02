package app.velune.android

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import app.velune.bindings.remote.ControllerPhase
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.awaitAll
import app.velune.bindings.application.ProjectLibraryOperation
import app.velune.bindings.application.SessionInfo
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

internal data class SessionsActions(
    val open: (peer: String, ConversationTarget) -> Unit,
    val refresh: () -> Unit = {},
    val refreshDevice: (suspend (String) -> Unit)? = null,
    val filter: (String?) -> Unit = {},
    val devices: () -> Unit,
    val add: () -> Unit,
    val settings: () -> Unit,
    val newSession: () -> Unit,
    val problems: () -> Unit = {},
    val preferences: ((SessionBrowserPreferences) -> Unit)? = null,
    val archive: (() -> Unit)? = null,
    val scheduledTasks: (() -> Unit)? = null,
    val outbox: (() -> Unit)? = null,
    val outboxCount: Int = 0,
    val library: (() -> Unit)? = null,
    val back: (() -> Unit)? = null,
    val loadMore: suspend (SessionGroupId) -> Unit = {},
    val reorder: (suspend (SessionRow, ProjectLibraryOperation) -> Unit)? = null,
    val manage: (suspend (SessionRow, SessionManagementAction, String?) -> Unit)? = null,
    val newSessionIn: ((SessionGroupId) -> Unit)? = null,
    val canStartIn: (SessionGroupId) -> Boolean = { false },
    val markRead: (suspend (List<SessionRow>) -> Unit)? = null,
    val previousInfo: (SessionRow) -> SessionInfo? = { null },
    val readInfo: suspend (SessionRow) -> SessionInfo? = { null },
    val pending: (SessionRow) -> ConversationModel? = { null },
    val infoChanges: (SessionRow) -> Flow<Unit> = { emptyFlow() },
)

@Composable
internal fun SessionsScreen(
    hub: DeviceHub,
    browser: SessionBrowsers.Browser,
    preferences: SessionBrowserPreferences,
    actions: SessionsActions,
) {
    val archived = browser.list.archived
    val state by hub.state.collectAsState()
    val failure by hub.failure.collectAsState()
    val scope = rememberCoroutineScope()
    var refreshing by remember { mutableStateOf(false) }
    val snapshot = state
    val contacts = snapshot?.conversationContacts().orEmpty()
    val peers = contacts.mapTo(mutableSetOf()) { it.peerId }
    val effective = preferences.forDevices(peers)
    val shown = peers.filterTo(mutableSetOf()) { archived || effective.show(it) }
    LaunchedEffect(shown) { hub.view(shown) }
    val listings = contacts.map { contact ->
        key(contact.peerId) {
            val owner = browser.workspace(contact.peerId)
            val listing by owner.listing.collectAsState()
            val device = deviceSummary(checkNotNull(snapshot), contact, listing.path)
            val controller = snapshot.controllers.firstOrNull { it.peerId == contact.peerId }
            if (archived || effective.device == null || contact.peerId == effective.device) {
                val request = effective.core(contact.peerId, archived)
                val epoch = controller?.connectionEpoch?.takeIf { controller.phase == ControllerPhase.CONNECTED }
                val current by rememberUpdatedState(request to epoch)
                LaunchedEffect(owner, request, epoch) { owner.configureBrowser(request, epoch) }
                WhileVisible(owner, resume = {
                    owner.configureBrowser(current.first, current.second)
                    owner.resume()
                }, pause = owner::pause)
            }
            val block = rememberedAccessBlock(
                contact.peerId, controller?.phase == ControllerPhase.CONNECTED, remoteAccessBlock(controller?.errorCode, controller?.errorDetail),
            )
            val status = if (block == null) device.status else DeviceStatus(block.label, Tone.Negative)
            device.copy(status = status) to listing
        }
    }
    var showOutbox by remember { mutableStateOf(false) }
    if (showOutbox) OutboxSheet(hub) { showOutbox = false }
    SessionsContent(
        devices = if (snapshot == null) null else listings.map { it.first },
        listings = listings,
        preferences = effective,
        archived = archived,
        failure = failure,
        refreshing = refreshing,
        search = { peer, query, intent -> browser.workspace(peer).search(query, intent) },
        searches = browser.searches,
        actions = actions.copy(
            outbox = { showOutbox = true }, outboxCount = state?.outbox.orEmpty().size,
            // 入口只依赖可用的设备，打开对应页面时才读取资源库和定时任务。
            scheduledTasks = actions.scheduledTasks.takeIf { !archived && contacts.isNotEmpty() },
            library = actions.library.takeIf { !archived && contacts.isNotEmpty() },
            loadMore = { browser.workspace(it.peer).loadMore(it.group) },
            refreshDevice = { peer -> browser.workspace(peer).refresh() },
            manage = browser::manage,
            reorder = { row, operation -> browser.workspace(row.peer).reorder(operation) },
            previousInfo = { row -> browser.workspace(row.peer).previousInfo(row) },
            infoChanges = { row -> browser.workspace(row.peer).sessionInfoChanges() },
            readInfo = { row -> browser.workspace(row.peer).sessionInfo(row.listed.conversation.runtimeId, row.listed.conversation.id) },
            refresh = {
                logLoad("sessions_refresh_start")
                refreshing = true
                scope.launch {
                    val complete = coroutineScope {
                        shown.map { peer -> async { browser.workspace(peer).refresh() } }.awaitAll().all { it }
                    }
                    refreshing = false
                    logLoad(if (complete) "sessions_refresh_complete" else "sessions_refresh_failed")
                }
            },
        ),
    )
}
