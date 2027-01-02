package app.velune.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.Failure
import app.velune.bindings.application.DeliveredMessage
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private enum class ConversationPanel { INFO, BACKGROUND_TASKS, COLLABORATION, RETAINED_DRAFTS }

private enum class NewConversationPage(private val source: String) {
    COMPOSE("新会话"), PROJECTS("选择项目"), TARGETS("选择执行目标"), MANAGE("管理项目");

    val title: String get() = L10n.text(source)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ConversationContent(
    header: ConversationHeader,
    state: ConversationState,
    actions: ConversationActions,
    newSession: NewSessionContext? = null,
    existing: Boolean = state.conversation != null,
    listing: DeviceListing = DeviceListing(),
    quota: ConversationQuotaSource? = null,
    collaborationWorkspace: DeviceWorkspace? = null,
    listedUnread: Boolean = false,
    acknowledgeRead: (suspend (ConversationReference) -> Failure?)? = null,
    sessionMenu: SessionPageCommands? = null,
    menuOwner: ConversationMenuOwner = ConversationMenuOwner(null, state.contextRuntimeId, header.conversationId),
    reading: ConversationReadingState = remember(header.conversationId) { ConversationReadingState() },
    outbox: (@Composable () -> Unit)? = null,
) {
    var followLatest by reading.followLatest
    val expandedWork = reading.expandedWork
    val expandedBlocks = reading.expandedBlocks
    var findQuery by rememberSaveable(header.conversationId) { mutableStateOf<String?>(null) }
    var chosenHit by remember(header.conversationId) { mutableStateOf<HitPosition?>(null) }
    val finding = findQuery != null
    var refreshWasRunning by remember(header.conversationId) { mutableStateOf(false) }
    var refreshCompleted by remember(header.conversationId) { mutableStateOf(false) }
    LaunchedEffect(state.refreshing, header.conversationId) {
        if (state.refreshing) {
            refreshWasRunning = true
            refreshCompleted = false
        } else if (refreshWasRunning) {
            refreshWasRunning = false
            if (state.failure == null && state.transcript.failure == null && state.transcript.observationFailure == null) {
                refreshCompleted = true
                delay(1200)
                refreshCompleted = false
            }
        }
    }
    val findWork = remember(finding) { mutableStateMapOf<String, Boolean>().apply { putAll(expandedWork) } }
    val findBlocks = remember(finding) { mutableStateMapOf<String, Boolean>().apply { putAll(expandedBlocks) } }
    val work = if (finding) findWork else expandedWork
    val blocks = if (finding) findBlocks else expandedBlocks
    val q = findQuery?.trim().orEmpty()
    val language = L10n.language
    var sources by remember(finding, header.conversationId, language) { mutableStateOf<List<FindSource>?>(null) }
    LaunchedEffect(state.transcript.entries, finding, language) {
        if (finding) sources = withContext(Dispatchers.Default) { transcriptFindSources(state.transcript.entries) }
    }
    val searchable = sources
    val openBlocks = if (finding) findBlocks.toMap() else emptyMap()
    var matches by remember(q, header.conversationId, language) { mutableStateOf<List<TranscriptHit>?>(null) }
    LaunchedEffect(searchable, q, openBlocks) {
        if (searchable != null && q.isNotEmpty()) {
            matches = withContext(Dispatchers.Default) { transcriptHits(searchable, q, openBlocks) }
        }
    }
    val hits = matches.orEmpty()
    val currentHit = remember(hits, chosenHit) { hits.currentHit(chosenHit) }
    val forcedWork = currentHit?.source?.work
    val forcedGroup = currentHit?.source?.group
    val transcript by remember(state.transcript.entries, work, forcedWork, forcedGroup) {
        derivedStateOf {
            val visible = work.toMutableMap()
            forcedWork?.let { visible[it] = true }
            forcedGroup?.let { visible[it] = true }
            transcriptRows(state.transcript.entries, visible)
        }
    }
    val keyboard = LocalSoftwareKeyboardController.current
    val closeFind = {
        keyboard?.hide()
        findQuery = null
        chosenHit = null
    }
    BackHandler(enabled = finding, onBack = closeFind)
    val runNotice = remember(state.controls.failureNotice, state.transcript.entries) {
        conversationRunNotice(state)
    }
    val recovering = runNotice as? ConversationRunNotice.Recovering
    val workStatus = state.workStatus(runNotice)
    val showWorking = workStatus != null
    val leadingOffset = (if (showWorking) 1 else 0) + (if (state.outgoing != null) 1 else 0)
    val initial = remember(reading) { reading.anchor?.resolve(transcript, leadingOffset) }
    val list = rememberLazyListState(initial?.first ?: 0, initial?.second ?: 0)
    var beforeFind by remember(header.conversationId) { mutableStateOf<TranscriptAnchor?>(null) }
    var followedBeforeFind by remember(header.conversationId) { mutableStateOf<Boolean?>(null) }
    var toolEditTarget by remember(header.conversationId) { mutableStateOf<String?>(null) }
    LaunchedEffect(finding) {
        if (!finding) followedBeforeFind?.let { follow ->
            followLatest = follow
            val target = beforeFind?.resolve(transcript, leadingOffset)
            if (follow) list.requestScrollToItem(0)
            else if (target != null) list.requestScrollToItem(target.first, target.second)
            beforeFind = null
            followedBeforeFind = null
        }
    }
    LaunchedEffect(toolEditTarget, transcript, leadingOffset) {
        val target = toolEditTarget ?: return@LaunchedEffect
        val index = transcript.indexOfFirst { it.key == target }
        if (index >= 0) {
            list.requestScrollToItem(index + leadingOffset)
            toolEditTarget = null
        }
    }
    DisposableEffect(list, reading) {
        onDispose {
            val index = list.firstVisibleItemIndex
            val key = list.layoutInfo.visibleItemsInfo.firstOrNull { it.index == index }?.key as? String
            reading.anchor = if (followLatest || key == null) null else TranscriptAnchor(key, index, list.firstVisibleItemScrollOffset)
        }
    }
    val ime = WindowInsets.ime
    val density = LocalDensity.current
    val messageLineHeight = BaseTypography.bodyLarge.scaled(LocalAppearance.current.messageScale).lineHeight
    val followLatestEndSlopPx = with(density) { 8.dp.roundToPx() }
    val jumpToLatestEndClearancePx = with(density) { jumpToLatestEndClearance(messageLineHeight.toDp()).roundToPx() }
    val endVisibility = remember(list, followLatestEndSlopPx, jumpToLatestEndClearancePx) {
        derivedStateOf {
            transcriptEndVisibility(
                list.firstVisibleItemIndex,
                list.firstVisibleItemScrollOffset,
                followLatestEndSlopPx,
                jumpToLatestEndClearancePx,
            )
        }
    }
    // The first match is also a selection. More history and streaming text must not move it.
    LaunchedEffect(currentHit?.position) {
        val hit = currentHit ?: return@LaunchedEffect
        val hitRow = transcript.indexOfFirst { it.key == hit.source.row }
        if (hitRow >= 0) {
            chosenHit = hit.position
            followLatest = false
            list.scrollToItem(hitRow + leadingOffset)
        }
    }
    // 键盘晚于首个结果出现时，反向列表可能把命中行推到顶部之外。
    val findKeyboardOpen by remember(ime, density) { derivedStateOf { ime.getBottom(density) > 0 } }
    LaunchedEffect(finding && findKeyboardOpen) {
        val row = currentHit?.source?.row ?: return@LaunchedEffect
        if (findKeyboardOpen && list.layoutInfo.visibleItemsInfo.none { it.key == row }) {
            val index = transcript.indexOfFirst { it.key == row }
            if (index >= 0) list.requestScrollToItem(index + leadingOffset)
        }
    }
    val scope = rememberCoroutineScope()
    val outline = remember(state.transcript.entries, language) { outlineTurns(state.transcript.entries) }
    val hasOutline = outline.isNotEmpty() || state.transcript.historyPaging?.hasOlder == true
    var transcriptPanel by rememberSaveable(menuOwner) { mutableStateOf<TranscriptPanel?>(null) }
    var outlineTarget by remember(reading) { mutableStateOf<String?>(null) }
    LaunchedEffect(outlineTarget) {
        val key = outlineTarget ?: return@LaunchedEffect
        val index = transcript.indexOfFirst { it.key == key }
        if (index >= 0) list.revealOutlineTurn(leadingOffset + index, key)
        outlineTarget = null
    }
    val openAfterKeyboardDismissal = rememberOpenAfterKeyboardDismissal()
    val setup = newSession?.takeIf { state.conversation == null && state.outgoing == null && state.transcript.entries.isEmpty() }
    var page by remember { mutableStateOf(NewConversationPage.COMPOSE) }
    var projectQuery by rememberSaveable { mutableStateOf("") }
    var selectedProject by remember { mutableStateOf<ProjectOption?>(null) }
    var manageFrom by remember { mutableStateOf(NewConversationPage.PROJECTS) }
    var destination by remember { mutableStateOf<NewConversationDestination?>(null) }
    var destinationError by remember { mutableStateOf(false) }
    var executionSettings by remember { mutableStateOf<ExecutionSettingsStep?>(null) }
    val openExecutionSettings: (ExecutionSettingsStep) -> Unit = { step ->
        openAfterKeyboardDismissal { executionSettings = step }
    }
    val back: () -> Unit = {
        when (page) {
            NewConversationPage.COMPOSE -> actions.back()
            NewConversationPage.PROJECTS -> page = NewConversationPage.COMPOSE
            NewConversationPage.TARGETS -> page = NewConversationPage.PROJECTS
            NewConversationPage.MANAGE -> page = manageFrom
        }
    }
    BackHandler(enabled = page != NewConversationPage.COMPOSE, onBack = back)
    val applyDestination: (NewConversationDestination) -> Unit = { choice ->
        destinationError = setup?.selectDestination?.invoke(choice) != true
        destination = null
        if (!destinationError) {
            executionSettings = null
            page = NewConversationPage.COMPOSE
        }
    }
    val chooseDestination: (NewConversationDestination) -> Unit = { choice ->
        openAfterKeyboardDismissal {
            if (choice.peer != setup?.peer && state.composer.attachments.isNotEmpty()) destination = choice
            else applyDestination(choice)
        }
    }
    val manageProjects: (ProjectOption?) -> Unit = { project ->
        selectedProject = project
        manageFrom = page
        openAfterKeyboardDismissal { page = NewConversationPage.MANAGE }
    }
    var editing by remember(header.conversationId) { mutableStateOf<DeliveredMessage?>(null) }
    var replacementId by remember(header.conversationId) { mutableStateOf<String?>(null) }
    PreserveReadingPosition(
        list, state.transcript.entries, transcript, leadingOffset,
        reading = !followLatest && !finding && followedBeforeFind == null && toolEditTarget == null &&
            outlineTarget == null && replacementId == null && state.outgoing == null,
    )
    LaunchedEffect(replacementId, transcript, showWorking, state.outgoing != null) {
        val id = replacementId ?: return@LaunchedEffect
        val index = transcript.indexOfFirst { it is TranscriptRow.Message && it.value.message.id == id }
        if (index >= 0) {
            followLatest = false
            list.requestScrollToItem(leadingOffset + index)
            replacementId = null
        }
    }
    var forking by remember { mutableStateOf<String?>(null) }
    var panel by remember { mutableStateOf<ConversationPanel?>(null) }
    val quotaResult = remember(quota?.key) { mutableStateOf(ConversationQuotaResult()) }
    var failureDetails by remember(header.conversationId) { mutableStateOf<String?>(null) }
    var showQueue by remember { mutableStateOf(false) }
    val snackbars = LocalAppSnackbars.current
    var seenWithdrawal by remember { mutableStateOf(state.queue.withdrawal?.sequence) }
    LaunchedEffect(state.queue.withdrawal) {
        val receipt = state.queue.withdrawal ?: return@LaunchedEffect
        if (receipt.sequence == seenWithdrawal) return@LaunchedEffect
        seenWithdrawal = receipt.sequence
        showQueue = false
        if (receipt.retainedPreviousInput &&
            snackbars.state.showSnackbar(L10n.text("已撤回，原输入已保存为草稿"), actionLabel = L10n.text("查看")) == SnackbarResult.ActionPerformed
        ) {
            panel = ConversationPanel.RETAINED_DRAFTS
        }
    }
    // Keep unfinished answers while temporarily viewing an attachment. Never save secret answers in a Bundle.
    val pendingInteraction = state.interactions.firstOrNull()
    val drafts = remember(state.conversation?.id) { mutableMapOf<String, QuestionDraft>() }
    val retainedIDs = state.controls.interactionReplies.map { it.interactionId }.toSet() + state.interactions.map { it.id }
    LaunchedEffect(retainedIDs) { drafts.keys.retainAll(retainedIDs) }
    val emptyAnswers = remember { QuestionDraft(null) }
    val answers = pendingInteraction?.let { drafts.getOrPut(it.id) { QuestionDraft(it.kind) } } ?: emptyAnswers
    val attachmentController = rememberChatAttachments(actions.history.chatAttachments)
    attachmentController?.linkedFile?.let { request ->
        key(request) { LinkedFilePreview(request, attachmentController) { attachmentController.linkedFile = null } }
    }
    val saveAttachmentAs = rememberAttachmentSave(attachmentController)
    val chatAttachments = remember(state.transcript.entries, attachmentController) {
        if (attachmentController == null) emptyList() else state.transcript.entries.asReversed().flatMap { entry ->
            when (entry) {
                is TranscriptEntry.Message -> entry.message.blocks.indices.mapNotNull { entry.message.chatAttachment(it, entry.blockOffset) }
                is TranscriptEntry.Work -> entry.members.asReversed().flatMap { message ->
                    message.blocks.indices.mapNotNull { message.chatAttachment(it) }
                }
            }
        }
    }
    var showAttachments by rememberSaveable(header.conversationId) { mutableStateOf(false) }
    val viewingImage = attachmentController?.image
    if (attachmentController != null && (showAttachments || viewingImage != null)) {
        val galleryState = rememberLazyListState()
        if (viewingImage != null) ChatImageViewer(viewingImage, attachmentController)
        else ChatAttachmentGallery(chatAttachments, galleryState, attachmentController, saveAttachmentAs) { showAttachments = false }
        return
    }

    val notices = remember(
        transcript, header.connection, runNotice, finding, editing != null,
        state.transcript.observationFailure, state.transcript.failure, state.failure, state.composer.failure, state.controls.guestConnectionLost,
    ) {
        state.transcriptNotices(transcript, header.connection, runNotice, finding, editing != null)
    }
    val showTool: (ConversationTool) -> Unit = { tool ->
        when (tool) {
            ConversationTool.FIND -> {
                val index = list.firstVisibleItemIndex
                val key = list.layoutInfo.visibleItemsInfo.firstOrNull { it.index == index }?.key as? String
                beforeFind = key?.let { TranscriptAnchor(it, index, list.firstVisibleItemScrollOffset) }
                followedBeforeFind = followLatest
                findQuery = ""
            }
            ConversationTool.OUTLINE -> openAfterKeyboardDismissal { transcriptPanel = TranscriptPanel.Outline }
            ConversationTool.ATTACHMENTS -> openAfterKeyboardDismissal { showAttachments = true }
            ConversationTool.INFO -> openAfterKeyboardDismissal { panel = ConversationPanel.INFO }
            ConversationTool.BACKGROUND_TASKS -> openAfterKeyboardDismissal { panel = ConversationPanel.BACKGROUND_TASKS }
            ConversationTool.COLLABORATION -> openAfterKeyboardDismissal { panel = ConversationPanel.COLLABORATION }
            ConversationTool.RETAINED_DRAFTS -> openAfterKeyboardDismissal { panel = ConversationPanel.RETAINED_DRAFTS }
        }
    }
    Scaffold(
        contentWindowInsets = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top),
        topBar = {
            Column {
                if (finding) {
                    val selected = currentHit?.let(hits::indexOf) ?: -1
                    TranscriptFindBar(
                        findQuery.orEmpty(), when {
                            q.isEmpty() -> ""
                            matches == null -> L10n.text("查找中…")
                            selected < 0 -> L10n.text("无匹配")
                            else -> "${selected + 1}/${hits.size}"
                        },
                        selected >= 0, state.transcript.historyPaging, !state.refreshing && !header.connectionInterrupted,
                        changeQuery = { findQuery = it; chosenHit = null },
                        step = { direction ->
                            if (selected >= 0) chosenHit = hits[(selected + direction + hits.size) % hits.size].position
                        },
                        close = closeFind, load = actions.history.loadOlderHistory, refresh = actions.history.refresh,
                    )
                } else TopAppBar(
                    navigationIcon = { IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) } },
                    title = {
                        val title = if (page == NewConversationPage.COMPOSE) header.title else page.title
                        if (page == NewConversationPage.COMPOSE) ConversationBarTitle(
                            header, retry = actions.history.retryConnection,
                            showInfo = if (existing) ({ showTool(ConversationTool.INFO) }) else null,
                        )
                        else Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    },
                    actions = {
                        if (page != NewConversationPage.COMPOSE) return@TopAppBar
                        ConversationMenu(
                            state, existing, connected = !header.connectionInterrupted,
                            hasOutline = hasOutline, hasAttachments = chatAttachments.isNotEmpty(),
                            turns = actions.composer.turns, openProblems = actions.openProblems,
                            refresh = actions.history.refresh, refreshCompleted = refreshCompleted,
                            show = showTool, owner = menuOwner, session = sessionMenu,
                        )
                    },
                )
                header.connection.terminal?.takeIf { page == NewConversationPage.COMPOSE }?.let { status ->
                    TerminalConversationConnection(status, actions.openProblems, actions.history.retryConnection)
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
            }
        },
    ) { padding ->
        Column(
            Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding()
                .windowInsetsPadding(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom)),
        ) {
            Box(Modifier.weight(1f).fillMaxWidth()) {
                when {
                    setup != null && page != NewConversationPage.COMPOSE -> {
                        val current = setup.destination
                        val liveProject = selectedProject?.let { selected ->
                            setup.projects().find {
                                it.device.peerId == selected.device.peerId && it.project.project == selected.project.project
                            }
                        }
                        when (page) {
                            NewConversationPage.COMPOSE -> Unit
                            NewConversationPage.PROJECTS -> NewConversationProjects(setup, projectQuery, { projectQuery = it }, chooseDestination, select = { project ->
                                if (project == null) {
                                    chooseDestination(NewConversationDestination(current.peer, current.runtimeId, null))
                                } else if (setup.isCurrentProject(project) && !setup.requiresProjectRepair()) {
                                    openAfterKeyboardDismissal { page = NewConversationPage.COMPOSE }
                                } else {
                                    selectedProject = project
                                    val sites = setup.activeSites(project)
                                    val recent = setup.recentAgent(project.device.peerId, project.project.project)
                                    val site = sites.find { it.device.peerId == current.peer && it.agent.id == current.runtimeId }
                                        ?: sites.find { it.agent.id == recent }
                                        ?: sites.singleOrNull()
                                    if (site != null) chooseDestination(site.destination())
                                    else openAfterKeyboardDismissal { page = NewConversationPage.TARGETS }
                                }
                            }, manage = { manageProjects(setup.projects().find(setup::isCurrentProject)) })
                            NewConversationPage.TARGETS -> (liveProject ?: selectedProject)?.let { project ->
                                NewConversationProjectTargets(setup, project, chooseDestination) { manageProjects(project) }
                            }
                            NewConversationPage.MANAGE -> NewConversationProjectManagement(setup, liveProject ?: selectedProject, chooseDestination) {
                                page = manageFrom
                            }
                        }
                    }
                    setup == null && (state.loading || state.transcript.readPending && state.conversation == null && !notices.hasContent) ->
                        CircularProgressIndicator(Modifier.align(Alignment.Center))
                    state.transcript.entries.isEmpty() && state.outgoing == null && state.conversation == null && !notices.hasContent -> Unit
                    else -> Transcript(
                        state, transcript, list, actions.history.load,
                        workStatus = workStatus,
                        onToggleWork = { key, open ->
                            expandedWork[key] = open
                            work[key] = open
                        },
                        onShowEdit = { workKey, group, call ->
                            followLatest = false
                            work[workKey] = true
                            work[group] = true
                            blocks[call.messageId + "/" + call.start] = true
                            if (!header.connectionInterrupted && state.transcript.payloadRequests.containsKey(call.messageId)) {
                                actions.history.load(call.messageId)
                            }
                            toolEditTarget = "$workKey/step/${call.id}"
                        },
                        expanded = blocks,
                        finding = finding,
                        marks = TranscriptFindMarks(q, currentHit).takeIf { q.isNotEmpty() },
                        openFileLink = { message, href -> attachmentController?.openLink(message, href) },
                        attachment = { message, index, offset ->
                            val item = if (attachmentController == null) null else message.chatAttachment(index, offset)
                            if (item != null && attachmentController != null) ChatAttachmentItem(item, attachmentController, saveAttachmentAs)
                            else AttachmentLabel(message.blocks[index])
                        },
                        harnesses = listing.harnessLabels,
                        runNotice = runNotice,
                        notices = notices,
                        dismissFailure = actions.history.dismissFailure,
                        showFailure = { message -> openAfterKeyboardDismissal { failureDetails = message } },
                        onShowTurnDetails = { key -> openAfterKeyboardDismissal { transcriptPanel = TranscriptPanel.Details(key) } },
                        followLatest = followLatest,
                        onFollowLatest = { followLatest = it },
                        endVisibility = endVisibility,
                        loadOlder = actions.history.loadOlderHistory,
                        refreshHistory = actions.history.refresh,
                        connectionInterrupted = header.connectionInterrupted,
                        onEdit = { message -> openAfterKeyboardDismissal { editing = message } },
                        onFork = { userMessageId -> forking = userMessageId },
                        displayedRead = if (state.loading || acknowledgeRead == null) null else displayedReadReference(
                            state.conversation, false, listedUnread,
                        ),
                        acknowledgeRead = acknowledgeRead,
                        jumpToLatest = {
                            followLatest = true
                            list.requestScrollToItem(0)
                        },
                        openOutline = { showTool(ConversationTool.OUTLINE) },
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
            if (page == NewConversationPage.COMPOSE) {
                pendingInteraction?.let { interaction ->
                    key(interaction.id) {
                        InteractionCard(
                            interaction, answers, busy = state.replyingInteractionId == interaction.id, connected = !header.connectionInterrupted,
                            access = state.controls.interactionReplies.find { it.interactionId == interaction.id },
                        ) { reply -> actions.composer.turns.reply(interaction.id, reply) }
                    }
                }
            }
            snackbars.host()
            if (page == NewConversationPage.COMPOSE && !finding) {
                outbox?.invoke()
                ConversationComposer(
                    state, actions.composer, listing, header.connectionInterrupted,
                    canDefer = existing && header.connection.canDefer,
                    dispatchPending = header.dispatchPending,
                    newConversation = setup != null, destinationPending = destination != null,
                    projectUnavailable = setup?.requiresProjectRepair() == true,
                    openExecutionSettings = openExecutionSettings,
                    showQueue = { openAfterKeyboardDismissal { showQueue = true } },
                    queueSheetVisible = showQueue,
                    automaticRecovery = recovering != null,
                    destinationControls = setup?.let { context ->
                        @Composable {
                            NewConversationSelectors(
                                context, enabled = !state.busy && !state.composer.uploadingAttachment && !state.execution.switchingRuntime,
                                onProject = {
                                    projectQuery = ""
                                    openAfterKeyboardDismissal { page = NewConversationPage.PROJECTS }
                                },
                                onDevice = { openExecutionSettings(ExecutionSettingsStep.DEVICE) },
                                onManage = { manageProjects(context.projects().find(context::isCurrentProject)) },
                            )
                        }
                    },
                )
            }
        }
    }
    failureDetails?.let { FailureDetailsDialog(it) { failureDetails = null } }
    if (showQueue) ConversationQueueSheet(state, header, listing, actions.composer.delivery.queueActions) { showQueue = false }
    executionSettings?.let { firstStep ->
        ConversationExecutionSettings(
            firstStep, setup, header, state.executionSettings(), listing, actions.execution,
            dismiss = { executionSettings = null },
            choose = chooseDestination,
            quota = quota,
            quotaResult = quotaResult,
        )
    }
    destination?.let { choice ->
        val deviceName = setup?.devices?.firstOrNull { it.first.peerId == choice.peer }?.first?.name ?: L10n.text("所选设备")
        AlertDialog(
            onDismissRequest = { destination = null },
            title = { Text(L10n.text("切换执行设备？")) },
            text = {
                Column {
                    Text(L10n.text("执行设备：{value}", deviceName))
                    Text(if (state.composer.draft.isEmpty()) L10n.text("附件留在原设备。") else L10n.text("正文会带过去，附件留在原设备。"))
                }
            },
            confirmButton = { TextButton(onClick = { applyDestination(choice) }) { Text(L10n.text("切换")) } },
            dismissButton = { TextButton(onClick = { destination = null }) { Text(L10n.text("取消")) } },
        )
    }
    if (destinationError) {
        AlertDialog(
            onDismissRequest = { destinationError = false },
            title = { Text(L10n.text("执行目标暂不可用")) },
            text = { Text(L10n.text("项目和草稿已保留，请检查设备连接后再选择。")) },
            confirmButton = { TextButton(onClick = { destinationError = false }) { Text(L10n.text("确定")) } },
        )
    }
    when (panel) {
        ConversationPanel.INFO -> ActionSheet(dismiss = { panel = null }) {
            ConversationInfoPage(sessionMenu, header.title)
        }
        ConversationPanel.BACKGROUND_TASKS -> BackgroundTasksSheet(
            state.backgroundTasks, state.conversation?.id, header, onDismiss = { panel = null }, onRefresh = actions.background.refreshBackgroundTasks,
            onLoadOutput = actions.background.loadBackgroundTaskOutput, onStop = actions.background.stopBackgroundTask,
        )
        ConversationPanel.COLLABORATION -> {
            if (collaborationWorkspace != null) WhileVisible(
                collaborationWorkspace, resume = collaborationWorkspace::resume, pause = collaborationWorkspace::pause,
            )
            LinkedConversations(state, header, listing, actions.collaboration, onDismiss = { panel = null })
        }
        ConversationPanel.RETAINED_DRAFTS -> RetainedDraftSheet(state, actions.composer.recoverInput) { panel = null }
        null -> Unit
    }
    transcriptPanel?.let { route ->
        val current = remember {
            currentOutlineKey(
                outlineKeys = outline.mapTo(HashSet()) { it.key },
                rows = transcript,
                visibleKeys = list.layoutInfo.visibleItemsInfo.mapNotNull { it.key as? String },
            )
        }
        TranscriptSheet(
            route, navigate = { transcriptPanel = it },
            entries = state.transcript.entries, labels = listing.harnessLabels,
            outline = outline, current = current, paging = state.transcript.historyPaging,
            connected = !header.connectionInterrupted && !state.refreshing,
            loadOlder = actions.history.loadOlderHistory,
            refresh = actions.history.refresh,
            jump = { key ->
                val index = transcript.indexOfFirst { it.key == key }
                if (index >= 0) {
                    followLatest = leadingOffset + index == 0
                    outlineTarget = key
                    transcriptPanel = null
                }
            },
        )
    }
    editing?.let { message ->
        key(message.id) {
            EditMessageSheet(
                message, header, listing, state.running, actions.history.historyEdit,
                dismiss = { editing = null },
                copied = {
                    editing = null
                    scope.launch { snackbars.state.showSnackbar(L10n.text("已复制")) }
                },
                applied = { id ->
                    if (id != null) {
                        followLatest = false
                        replacementId = id
                    }
                    editing = null
                },
            )
        }
    }
    forking?.let { userMessageId ->
        var forkPending by remember(userMessageId) { mutableStateOf(false) }
        var forkFailed by remember(userMessageId) { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { if (!forkPending) forking = null },
            title = { Text(L10n.text("从此轮分叉新会话？")) },
            text = {
                Column {
                    Text(L10n.text("新会话将包含截至本轮结束的全部内容，原会话保持不变。"))
                    if (forkFailed) Text(state.failure ?: L10n.text("无法创建分叉"), color = MaterialTheme.colorScheme.error,
                        style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(top = 8.dp))
                }
            },
            confirmButton = {
                TextButton(enabled = !forkPending && !header.connectionInterrupted && state.transcript.canFork, onClick = {
                    forkPending = true
                    forkFailed = false
                    actions.history.forkConversation(userMessageId) { forked ->
                        forkPending = false
                        if (forked) forking = null else forkFailed = true
                    }
                }) {
                    if (forkPending) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    else Text(if (forkFailed) L10n.text("重试") else L10n.text("创建分叉"))
                }
            },
            dismissButton = { TextButton(enabled = !forkPending, onClick = { forking = null }) { Text(L10n.text("取消")) } },
        )
    }
}
