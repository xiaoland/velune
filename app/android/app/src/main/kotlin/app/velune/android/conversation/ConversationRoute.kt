package app.velune.android

import kotlinx.coroutines.flow.map
import android.os.SystemClock
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.ComposerDraftAction
import app.velune.bindings.remote.ControllerPhase
import kotlinx.coroutines.CancellationException

internal data class ConversationHeader(
    val title: String,
    val harness: HarnessLabel?,
    val device: String?,
    val project: String?,
    val connection: ConversationConnection = ConversationConnection(),
    val nativeId: String? = null,
    val conversationId: String? = null,
    val deviceNameAmbiguous: Boolean = false,
    val dispatchPending: Boolean = false,
) {
    val connectionInterrupted: Boolean get() = connection.interrupted
}

@Composable
fun ConversationScreen(
    hub: DeviceHub,
    peer: String,
    workspace: DeviceWorkspace,
    model: ConversationModel,
    back: () -> Unit,
    openConversation: (ConversationTarget.Existing) -> Unit = {},
    openProblems: (ProblemLocation) -> Unit = {},
    newSession: NewSessionContext? = null,
) {
    val state by model.state.collectAsState()
    val remote by hub.state.collectAsState()
    val offline by hub.offline.collectAsState()
    val listing by workspace.listing.collectAsState()
    WhileVisible(model, resume = model::resume, pause = model::pause)
    ReportLoadFrame("conversation_body", state.conversation != null && !state.loading)
    if (state.conversation != null) LaunchedEffect(workspace) { workspace.ensureCatalog() }
    val target = model.target
    val existingTarget = target as? ConversationTarget.Existing
    val unreadAtOpen = remember(model) { existingTarget?.listedUnread == true }
    val conversationId = state.conversation?.id ?: existingTarget?.conversationId
    val listed = listing.conversations.firstOrNull { it.conversation.id == conversationId }
    val contacts = remote?.contacts.orEmpty()
    val contact = contacts.firstOrNull { it.peerId == peer }
    val device = contact?.let { deviceLabel(peer, it.name, contacts) }
    val controller = remote?.controllers?.firstOrNull { it.peerId == peer }
    LaunchedEffect(model, controller?.phase) {
        if (controller?.phase == ControllerPhase.CONNECTED &&
            (state.transcript.disconnected || state.composer.disconnected || state.conversation == null)
        ) model.retryConnection()
    }
    val accessBlock = rememberedAccessBlock(
        peer, controller?.phase == ControllerPhase.CONNECTED,
        remoteAccessBlock(controller?.errorCode, controller?.errorDetail) ?: state.transcript.accessBlock ?: state.composer.accessBlock,
    )
    val terminalConnection = when {
        contact?.paused == true -> DeviceStatus(L10n.text("此设备已停用"), Tone.Neutral)
        contact != null && !contact.hostsSessions ->
            DeviceStatus(RemoteAccessBlock.AUTHORIZATION.label, Tone.Negative)
        accessBlock != null -> DeviceStatus(accessBlock.label, Tone.Negative)
        controller?.phase == ControllerPhase.BLOCKED -> DeviceStatus(L10n.text("无法连接设备"), Tone.Negative)
        else -> null
    }
    val recovering = terminalConnection == null &&
        (state.transcript.disconnected || state.composer.disconnected ||
            contact != null && controller?.phase != ControllerPhase.CONNECTED)
    val recovery = recoveryNotice(peer, recovering && !offline)
    val connection = conversationConnection(terminalConnection, offline, recovering, recovery)
    key(offline) {
        ReportLoadFrame("conversation_offline_visible", offline && terminalConnection == null)
    }
    val header = ConversationHeader(
        title = state.conversation?.title?.localizedText ?: (target as? ConversationTarget.Existing)?.title ?: L10n.text("新会话"),
        harness = listing.harnessLabels[state.conversation?.runtimeId ?: existingTarget?.runtimeId ?: target.runtimeId],
        device = device?.text,
        deviceNameAmbiguous = device?.shortId != null,
        project = if (listed == null) existingTarget?.project else listed.project?.let(listing::projectName),
        connection = connection,
        dispatchPending = remote?.outbox.orEmpty().any {
            it.peerId == peer && it.conversationId == conversationId && !it.needsAttention
        },
        conversationId = conversationId,
        nativeId = listed?.nativeId?.takeIf(String::isNotBlank) ?: existingTarget?.nativeId,
    )
    val runtime = state.conversation?.runtimeId ?: existingTarget?.runtimeId
    val listedMenuRow = listed?.takeIf { it.conversation.runtimeId == runtime }?.let {
        listing.sessionRow(peer, device?.text.orEmpty(), it)
    }
    var resolvedMenuRow by remember(peer, runtime, conversationId) { mutableStateOf<SessionRow?>(null) }
    LaunchedEffect(peer, runtime, conversationId, listing.directoryRevision, listedMenuRow == null, connection.interrupted) {
        resolvedMenuRow = if (listedMenuRow == null && runtime != null && conversationId != null && !connection.interrupted) {
            try {
                workspace.menuRow(runtime, conversationId, device?.text.orEmpty())
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                null
            }
        } else null
    }
    // The host compares this with the time the user marked the conversation unread.
    val visitStarted = remember(model, conversationId) { SystemClock.elapsedRealtime() }
    val sessionMenu = (listedMenuRow ?: resolvedMenuRow)?.let { row ->
        SessionPageCommands(
            row.copy(manageable = row.manageable && !connection.interrupted),
            previousInfo = workspace::previousInfo,
            infoChanges = { workspace.sessionInfoChanges() },
            readInfo = { workspace.sessionInfo(it.listed.conversation.runtimeId, it.listed.conversation.id) },
        ) { target, action, value ->
            workspace.manage(target, action, value)
            if (action == SessionManagementAction.Delete) back()
        }
    }
    val quotaKey = conversationQuotaKey(peer, state, listing)
    val quota = remember(model, quotaKey) {
        quotaKey?.let { key ->
            ConversationQuotaSource(
                key,
                hub.requests.dataChanges(peer, setOf(DataTopic.PROVIDER_QUOTA, DataTopic.PROVIDER_ACCOUNT)),
            ) { refresh ->
                if (refresh) model.io(NativeOperation.CONVERSATION_READ) { it.composerQuota(key.context(), true) }
                else model.observe { it.composerQuota(key.context(), false) }
            }
        }
    }
    ConversationContent(header, state, remember(
        model, back, openConversation, openProblems, conversationId,
        state.conversation, state.contextRuntimeId,
    ) {
        ConversationActions(
            back = back,
            openProblems = { openProblems(ProblemLocation(peer, conversationId)) },
            composer = ComposerActions(
                focusRequested = model.composerFocusRequested,
                focusHandled = model::composerFocusHandled,
                editDraft = model.composer::editDraft,
                recoverInput = { entry ->
                    when (val action = entry.action) {
                        is ComposerDraftAction.BindInput -> model.composer.recoverInput(action.inputId)
                        is ComposerDraftAction.OpenConversation -> {
                            openConversation(ConversationTarget.Existing(action.runtimeId, action.conversationId, entry.conversationTitle.orEmpty()))
                            true
                        }
                    }
                },
                addAttachments = model.composer::addAttachments,
                removeAttachment = model.composer::removeAttachment,
                turns = TurnActions(
                    send = model.submission::send,
                    queue = model.submission::queue,
                    steer = model.submission::steer,
                    resumeTurn = model::resumeTurn,
                    stop = model::stop,
                    reply = model::reply,
                    compact = model::compact,
                    setConversationHandoff = model::setConversationHandoff,
                    takeover = model::takeover,
                ),
                delivery = QueueDeliveryActions(
                    resumeQueue = model::resumeQueue,
                    resolveQueuedDelivery = model::resolveQueuedDelivery,
                    queueActions = QueueActions(model::changeQueued, model::queueExecutionOptions, model::uploadQueuedAttachment,
                        refreshCatalog = { options, mode -> model.historyEditor.refreshCatalog(checkNotNull(model.snapshot), options, mode) },
                        catalogChanges = model.hub.requests.dataChanges(model.peer, app.velune.bindings.application.DataTopic.RUNTIME_MODELS).map { Unit }),
                ),
            ),
            execution = ExecutionSettingsChoices(
                selectRuntime = model.composer::selectRuntime,
                select = model.composer::select,
                selectEffort = model.composer::selectEffort,
                selectPermissionMode = model.composer::selectPermissionMode,
                loadComposerCatalog = model.composer::loadComposerCatalog,
                retry = model.composer::retryExecutionSettings,
            ),
            history = TranscriptActions(
                load = { model.loadPayload(it) },
                refresh = model::refresh,
                dismissFailure = model::dismissFailure,
                loadOlderHistory = model::loadOlderHistory,
                retryConnection = model::retryConnection,
                historyEdit = model.historyEditActions(openConversation),
                forkConversation = { id, complete -> model.forkConversation(id, openConversation, complete) },
                chatAttachments = state.conversation?.let { model.chatAttachments(it, state.contextRuntimeId) },
            ),
            background = BackgroundTaskActions(
                refreshBackgroundTasks = model.backgroundTasks::refresh,
                loadBackgroundTaskOutput = model.backgroundTasks::loadOutput,
                stopBackgroundTask = model.backgroundTasks::stop,
            ),
            collaboration = CollaborationActions(
                stopSubAgents = model::stopSubAgents,
                findLinkedConversation = model::findLinkedConversation,
                openConversation = openConversation,
            ),
        )
    },
        newSession = newSession,
        quota = quota,
        reading = model.reading,
        outbox = { ConversationOutbox(hub, peer, conversationId) },
        existing = target is ConversationTarget.Existing,
        listing = listing,
        collaborationWorkspace = workspace,
        listedUnread = listed?.unread ?: unreadAtOpen,
        acknowledgeRead = { workspace.acknowledgeDisplayedRead(it, visitStarted) },
        sessionMenu = sessionMenu,
        menuOwner = ConversationMenuOwner(peer, runtime, conversationId),
    )
}
