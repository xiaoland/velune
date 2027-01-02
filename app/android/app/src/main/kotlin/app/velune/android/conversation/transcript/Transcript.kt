package app.velune.android

import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.Failure
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TranscriptBlockRange

@Composable
internal fun JumpToLatestButton(jump: () -> Unit, openOutline: () -> Unit, modifier: Modifier = Modifier) {
    Surface(
        modifier.size(jumpToLatestButtonSize),
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.primary,
        shadowElevation = 6.dp,
    ) {
        Box(
            Modifier.fillMaxSize()
                .semantics { contentDescription = L10n.text("回到最新") }
                .clip(CircleShape)
                .combinedClickable(
                    role = Role.Button,
                    onClickLabel = L10n.text("回到最新"),
                    onLongClickLabel = L10n.text("会话大纲"),
                    onLongClick = openOutline,
                    onClick = jump,
                ),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Icons.Filled.ArrowDownward, contentDescription = null, modifier = Modifier.size(22.dp))
        }
    }
}

@Composable
internal fun Transcript(
    state: ConversationState,
    rows: List<TranscriptRow>,
    list: LazyListState,
    load: (String) -> Unit,
    workStatus: String?,
    onToggleWork: (String, Boolean) -> Unit,
    onShowEdit: (String, String, TranscriptBlockRange) -> Unit,
    expanded: MutableMap<String, Boolean>,
    finding: Boolean,
    marks: TranscriptFindMarks?,
    attachment: @Composable (DeliveredMessage, Int, Int) -> Unit,
    harnesses: Map<String, HarnessLabel>,
    runNotice: ConversationRunNotice?,
    notices: TranscriptNotices,
    dismissFailure: (String) -> Unit,
    showFailure: (String) -> Unit,
    onShowTurnDetails: (String) -> Unit,
    followLatest: Boolean,
    onFollowLatest: (Boolean) -> Unit,
    endVisibility: State<TranscriptEndVisibility>,
    loadOlder: () -> Unit,
    refreshHistory: () -> Unit,
    connectionInterrupted: Boolean,
    modifier: Modifier = Modifier,
    onEdit: (DeliveredMessage) -> Unit = {},
    onFork: (String) -> Unit = {},
    displayedRead: ConversationReference? = null,
    acknowledgeRead: (suspend (ConversationReference) -> Failure?)? = null,
    openFileLink: (DeliveredMessage, String) -> Unit = { _, _ -> },
    jumpToLatest: (() -> Unit)? = null,
    openOutline: (() -> Unit)? = null,
) {
    AcknowledgeDisplayedTranscript(list, rows, state.conversation?.id, displayedRead, state.transcript.latestReadMessageId, connectionInterrupted, acknowledgeRead)
    val spacing = LocalAppearance.current.spacingScale
    val latestReplyKey = remember(rows) {
        rows.asSequence().filterIsInstance<TranscriptRow.Message>()
            .firstOrNull { it.value.isAssistantReply && it.value.message.completed }?.key
    }
    var actionTarget by remember(state.conversation?.id) { mutableStateOf<String?>(null) }
    val openAfterKeyboardDismissal = rememberOpenAfterKeyboardDismissal()
    val copy = rememberCopy()
    fun payload(id: String) = PayloadControl(state.transcript.payloadRequests[id], !connectionInterrupted) { load(id) }
    val dragging by list.interactionSource.collectIsDraggedAsState()
    val browsing = state.transcript.historyPaging
    val hasOlder = browsing?.hasOlder == true
    val canLoadOlder = browsing != null && browsing.hasOlder && !browsing.loadingOlder &&
        !state.refreshing && !connectionInterrupted
    val (noticeTurn, inlineErrors) = when (runNotice) {
        is ConversationRunNotice.Recovering -> runNotice.turnKey to runNotice.records.map { it.error }
        is ConversationRunNotice.Failed -> runNotice.turnKey to listOfNotNull(runNotice.error)
        null -> null to emptyList()
    }
    val loadAutomatically = !finding && canLoadOlder && browsing?.olderFailure == null &&
        browsing?.requiresRefresh != true
    LaunchedEffect(list, endVisibility) {
        var userScroll = false
        snapshotFlow { Triple(dragging, list.isScrollInProgress, endVisibility.value.followLatestEndSlopExceeded) }.collect { (dragged, scrolling, followSlopExceeded) ->
            if (!userScroll && (dragged || scrolling && followSlopExceeded)) {
                userScroll = true
                onFollowLatest(false)
            } else if (userScroll && !dragged && !scrolling) {
                userScroll = false
                onFollowLatest(!followSlopExceeded)
            }
        }
    }
    LaunchedEffect(state.outgoing?.id) {
        if (state.outgoing != null) onFollowLatest(true)
    }
    LaunchedEffect(list, loadAutomatically) {
        if (loadAutomatically) snapshotFlow {
            list.layoutInfo.visibleItemsInfo.any { it.key == OlderHistoryRow }
        }.collect { atBoundary ->
            if (atBoundary) loadOlder()
        }
    }
    LaunchedEffect(followLatest, list, finding) {
        if (followLatest && !finding) snapshotFlow {
            !dragging && !list.isScrollInProgress && (list.firstVisibleItemIndex != 0 || list.firstVisibleItemScrollOffset != 0)
        }.collect { drifted ->
            if (drifted) list.requestScrollToItem(0)
        }
    }
    val showNotices: @Composable (String?) -> Unit = { row ->
        val latest = notices.latestRow == row
        val recovery = notices.recovery?.takeIf { notices.turnRow == row }
        val failures = listOfNotNull(notices.turnFailure?.takeIf { notices.turnRow == row }) +
            notices.otherFailures.takeIf { latest }.orEmpty()
        if (recovery != null) AutomaticRecoveryNotice(
            recovery, stopping = state.runState == RunState.STOPPING,
            openAfterKeyboardDismissal = openAfterKeyboardDismissal,
        )
        if (latest && notices.guestDisconnected) Text(
            L10n.text("与客机的连接已断开。客机可能仍在执行。"),
            modifier = Modifier.padding(vertical = 4.dp),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (failures.isNotEmpty()) Failure(failures, showFailure)
        val failure = state.controls.failureNotice
        if (failure != null && notices.turnRow == row && (recovery != null || notices.turnFailure != null)) {
            TextButton(onClick = { dismissFailure(failure.id) }) { Text(L10n.text("忽略此提示")) }
        }
    }
    BoxWithConstraints(modifier) {
        val bubbleWidth = maxWidth * 0.85f
        LazyColumn(
            state = list, reverseLayout = true, modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(horizontal = 16.dp * spacing, vertical = 12.dp * spacing),
            verticalArrangement = Arrangement.Bottom,
        ) {
            if (rows.isEmpty() && notices.hasContent) item(key = "conversation-notices") { showNotices(null) }
            if (workStatus != null) item(key = "work-status") { Box(Modifier.padding(top = 16.dp * spacing)) { TranscriptWorkStatus(workStatus) } }
            state.outgoing?.let { message -> item(key = message.id) {
                Box(Modifier.fillMaxWidth().padding(top = 16.dp * spacing), contentAlignment = Alignment.CenterEnd) {
                    UserBubble(message.blocks, bubbleWidth, pending = !message.acknowledged, unconfirmed = message.unconfirmed)
                }
            } }
            itemsIndexed(rows, key = { _, row -> row.key }) { index, row ->
                // The preceding bubble already ends in a full-height row of actions.
                val afterUser = (rows.getOrNull(index + 1) as? TranscriptRow.Message)?.value?.isUser == true
                val top = if (afterUser || index == rows.lastIndex && !hasOlder) 0.dp else 16.dp * spacing
                Column {
                    when (row) {
                        is TranscriptRow.WorkStep -> TranscriptFileLinks(row.message, openFileLink) {
                            WorkStep(row, expanded, payload(row.message.id), if (!finding && row.workKey == noticeTurn) inlineErrors else emptyList(), marks) { message, index ->
                                attachment(message, index, 0)
                            }
                        }
                        is TranscriptRow.ToolGroup -> ToolGroupHeader(row,
                            toggle = { onToggleWork(row.key, !row.open) },
                            showEdit = { onShowEdit(row.workKey, row.key, it) },
                        )
                        is TranscriptRow.WorkHeader -> {
                            val recovering = runNotice is ConversationRunNotice.Recovering && row.key == noticeTurn
                            if (!recovering || finding || row.value.members.any { message -> message.blocks.any { it !in inlineErrors } }) {
                                Box(Modifier.padding(top = top)) {
                                    WorkGroupHeader(
                                        row.value, row.open, row.value.settings?.runtimeId?.let(harnesses::get),
                                        running = row.value.running && !recovering,
                                        toggle = { onToggleWork(row.key, !row.open) },
                                        showDetails = { onShowTurnDetails(row.key) },
                                        showEdit = { group, call -> onShowEdit(row.key, group, call) },
                                    )
                                }
                            }
                        }
                        is TranscriptRow.Message -> Box(Modifier.padding(top = top)) {
                            val actions = remember(row, state.transcript.canFork) { row.controls(state) }
                            val direct = row.key == latestReplyKey
                            TranscriptFileLinks(row.value.message, openFileLink) {
                                MessageView(
                                    row.value.message, row.value.blockOffset, bubbleWidth, expanded, payload(row.value.message.id), marks,
                                    attachment = { message, index -> attachment(message, index, row.value.blockOffset) },
                                    onEdit = onEdit,
                                    inline = actions.takeIf { direct },
                                    onOpenActions = if (actions != null && !direct) {
                                        { openAfterKeyboardDismissal { actionTarget = row.key } }
                                    } else null,
                                    onFork = onFork,
                                    onDetails = onShowTurnDetails,
                                )
                            }
                        }
                    }
                    showNotices(row.key)
                }
            }
            if (hasOlder && !finding) item(key = OlderHistoryRow) {
                Column(Modifier.fillMaxWidth().heightIn(min = 48.dp), horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    browsing?.olderFailure?.let {
                        Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                    }
                    val expired = browsing?.requiresRefresh == true
                    if (expired || browsing?.olderFailure != null) {
                        TextButton(onClick = if (expired) refreshHistory else loadOlder, enabled = canLoadOlder) {
                            Text(if (expired) L10n.text("刷新会话") else L10n.text("重试"))
                        }
                    } else if (browsing?.loadingOlder == true || loadAutomatically) {
                        CircularProgressIndicator(Modifier.size(20.dp).semantics { contentDescription = L10n.text("正在读取更早消息") }, strokeWidth = 2.dp)
                    } else {
                        Text(L10n.text("更早消息"), style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
        }
        if (jumpToLatest != null && openOutline != null && endVisibility.value.jumpToLatestVisible) {
            JumpToLatestButton(
                jump = jumpToLatest,
                openOutline = openOutline,
                modifier = Modifier.align(Alignment.BottomEnd).padding(end = 16.dp, bottom = jumpToLatestBottomMargin),
            )
        }
    }
    actionTarget?.let { target ->
        val message = rows.firstOrNull { it.key == target } as? TranscriptRow.Message
        message?.controls(state)?.let { actions ->
            MessageActionSheet(
                actions,
                preview = actions.copyText?.trim() ?: message.value.message.originalAttachmentNames().firstOrNull() ?: L10n.text("消息操作"),
                onDismiss = { actionTarget = null },
                onCopy = copy,
                onFork = onFork,
                onDetails = onShowTurnDetails,
            )
        }
    }
}

private const val OlderHistoryRow = "older-history"
