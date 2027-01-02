package app.velune.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.ConversationWatch
import app.velune.bindings.application.ConversationObservation
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.RunState
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.SnapshotUpdate
import app.velune.bindings.application.SubmissionReceipt
import app.velune.bindings.BindingException
import app.velune.bindings.VeluneApplication
import android.os.SystemClock
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

class ConversationModel(
    internal val hub: DeviceHub,
    internal val peer: String,
    initial: ConversationTarget,
    internal val scope: CoroutineScope,
    initialDraft: String? = null,
    internal val onListChanged: () -> Unit = {},
    internal val onFirstSend: (ConversationTarget.New) -> Unit = {},
) {
    // A list activity timestamp and a transcript timestamp can differ even for an unchanged thread.
    internal val openedFrom = initial as? ConversationTarget.Existing
    internal val reading = ConversationReadingState()
    /** Set only when the user asked for this new conversation; the composer takes the caret once. */
    var composerFocusRequested by mutableStateOf(false)
        private set
    fun requestComposerFocus() { composerFocusRequested = true }
    fun composerFocusHandled() { composerFocusRequested = false }
    var target: ConversationTarget by mutableStateOf(initial)
        private set
    internal val mutableState = MutableStateFlow(
        ConversationState(
            loading = initial is ConversationTarget.Existing,
            execution = TurnExecutionState(selectedRuntimeId = initial.runtimeId),
        ),
    )
    val state: StateFlow<ConversationState> = mutableState.asStateFlow()
    private var polling: Job? = null
    private val transcriptPollWake = Channel<Unit>(Channel.CONFLATED)
    private val composerWake = Channel<Unit>(Channel.CONFLATED)
    internal val historyEditor = ConversationHistoryEditor(hub, peer) {
        snapshot?.conversation?.id ?: (target as? ConversationTarget.Existing)?.conversationId
    }
    internal val transcript = ConversationTranscript()
    internal val snapshot get() = transcript.snapshot
    private var conversationRead = 0L
    private val intents = ConversationIntentQueue(scope)
    private var olderHistory: Job? = null

    internal val backgroundTasks = ConversationBackgroundTasks(
        hub, peer, scope,
        target = { snapshot?.let { it.contextRuntimeId to it.conversation.id } },
        readState = { mutableState.value.backgroundTasks },
        updateState = { update -> mutableState.update { it.copy(backgroundTasks = update(it.backgroundTasks)) } },
    )

    internal fun requestTranscriptRefresh() { transcriptPollWake.trySend(Unit) }
    internal fun requestComposerRefresh() { composerWake.trySend(Unit) }

    internal fun retarget(destination: ConversationTarget) {
        target = destination
    }

    internal val composer = ConversationComposerSession(this, initialDraft)
    internal val submission = ConversationSubmission(this)
    internal val savingDraft get() = composer.savingDraft

    private val opening = if (initial is ConversationTarget.Existing) intents.submit {
        readConversation(initial, preferSnapshot = initial.liveTurnAtSelection)
    } else scope.launch { composer.pollComposer() }

    internal suspend fun <T> io(operation: NativeOperation, activityKey: String? = null, body: (VeluneApplication) -> T): T =
        hub.requests.call(peer, operation, snapshot?.conversation?.id ?: (target as? ConversationTarget.Existing)?.conversationId, activityKey, body)

    internal suspend fun <T> observe(activityKey: String? = null, body: (VeluneApplication) -> T): T =
        hub.requests.read(peer, NativeOperation.CONVERSATION_READ, snapshot?.conversation?.id ?: (target as? ConversationTarget.Existing)?.conversationId, activityKey, body)

    fun resume() {
        if (polling?.isActive == true) return
        polling = scope.launch {
            val resumedWatch = conversationWatch()
            val watch = MutableStateFlow(resumedWatch)
            launch { state.collect { watch.value = conversationWatch() } }
            launch {
                state.map { it.controls.inputAccess == InputAccess.CHECKING_CONTROL }
                    .distinctUntilChanged().collectLatest { checking ->
                        if (checking) withTimeoutOrNull(4_000L) {
                            while (true) { delay(200); composer.pollComposer() }
                        }
                    }
            }
            launch {
                state.map { it.transcript.readPending }
                    .distinctUntilChanged().collectLatest { pending ->
                        if (pending) withTimeoutOrNull(8_000L) {
                            while (true) { delay(700); readChange() }
                        }
                    }
            }
            launch { backgroundTasks.follow() }
            launch { composer.followModels() }
            launch { for (ignored in transcriptPollWake) readChange() }
            var lastComposer: ULong? = null
            var lastRuntimeModels: ULong? = null
            launch {
                // 正文先显示。让首读先用掉与正文并发取回的输入目录，再按版本核对
                // 期间收到的推送，避免 loading 变为 false 时抢先重读整份目录。
                opening.join()
                for (ignored in composerWake) {
                    state.first { !it.busy && !it.loading }
                    composer.synchronizeComposer()
                }
            }
            var connection = 0L
            hub.requests.conversationChanges(peer, watch).collect { change ->
                if (change.mode == ChangeFeedMode.DISCONNECTED) {
                    mutableState.updateTranscript { it.copy(disconnected = true) }
                }
                if (change.mode != ChangeFeedMode.PUSH) return@collect
                val restored = connection != change.connection
                connection = change.connection
                val expected = conversationWatch()
                if (expected != null && expected in change.transcripts) {
                    val delivered = change.transcripts.getValue(expected)
                    delivered.observation?.let { acceptObservation(it) }
                    readChange(delivered.update)
                } else if (restored) {
                    if (target is ConversationTarget.New) mutableState.updateTranscript {
                        it.copy(
                            disconnected = false,
                        )
                    }
                    else if (expected == null || mutableState.value.transcript.disconnected) readChange()
                    // 重新加入已有订阅时，在途等待可能只带列表和输入框。
                    // 只核对回来时尚未更新的游标，不阻塞其他窗口或输入框。
                    else if (expected == resumedWatch) requestTranscriptRefresh()
                }
                watch.value = conversationWatch()
                val runtimeModels = change.topics[DataTopic.RUNTIME_MODELS]
                if (restored || lastComposer != change.composer || lastRuntimeModels != runtimeModels) {
                    lastComposer = change.composer
                    lastRuntimeModels = runtimeModels
                    requestComposerRefresh()
                }
            }
        }
    }

    fun pause() {
        polling?.cancel()
        polling = null
        composer.leaving()
    }

    fun retargetableNewSession(): ConversationTarget.New? = composer.retargetableNewSession()

    fun updateNewSession(next: ConversationTarget.New) = composer.updateNewSession(next)

    private fun conversationWatch(): ConversationWatch? {
        val current = snapshot ?: return null
        val state = mutableState.value
        if (state.busy || state.refreshing || state.loading || transcript.needsFullSnapshot) return null
        return ConversationWatch(current.contextRuntimeId, current.conversation.id, current.cursor, state.transcript.observationCursor)
    }

    private fun acceptObservation(observation: ConversationObservation) {
        if (mutableState.value.transcript.observationCursor == observation.cursor) return
        mutableState.updateTranscript { it.withObservation(observation) }
    }

    private suspend fun readChange(delivered: SnapshotUpdate? = null) {
        val state = mutableState.value
        if (state.busy || state.refreshing || state.loading) return
        val current = snapshot
        if (current == null) {
            val existing = target as? ConversationTarget.Existing ?: return
            if (state.transcript.disconnected || state.transcript.readPending) readConversation(existing)
            return
        }
        try {
            val next = if (transcript.needsFullSnapshot) readFullTranscript(current) else {
                val update = delivered ?: observe("transcript-update") {
                    logLoad("conversation_snapshot_request")
                    it.snapshotUpdate(current.contextRuntimeId, current.conversation.id, current.cursor)
                }
                if (snapshot !== current || mutableState.value.busy || mutableState.value.refreshing) return
                when (update) {
                    is SnapshotUpdate.Changed -> update.snapshot
                    SnapshotUpdate.Unchanged -> null
                    SnapshotUpdate.Absent -> readFullTranscript(current)
                }
            }
            if (snapshot !== current || mutableState.value.busy || mutableState.value.refreshing) return
            if (next != null) {
                if (delivered != null) logLoad("conversation_change_received")
                if (!merge(next, current) && transcript.needsFullSnapshot && delivered != null) {
                    val full = readFullTranscript(current)
                    if (snapshot === current && full != null && !mutableState.value.busy && !mutableState.value.refreshing) {
                        merge(full, current)
                    }
                }
            } else {
                mutableState.update { it.copy(outgoing = transcript.reconcile(it.outgoing, justAcknowledged = false)) }
            }
            mutableState.updateTranscript { it.readSucceeded() }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (snapshot === current && !mutableState.value.busy && !mutableState.value.refreshing) {
                reportTranscriptReadFailure(error)
            }
        }
    }

    private suspend fun readFullTranscript(current: DeliveredSnapshot) =
        observe("transcript-full") { it.readConversation(current.conversation.runtimeId, current.conversation.id) }.snapshot

    private suspend fun readTranscriptWindow(runtime: String, id: String, before: String?) =
        observe("transcript-window:${before ?: "first"}") { it.readConversationTranscriptWindow(runtime, id, before) }

    fun retryConnection() {
        if (snapshot == null && mutableState.value.transcript.accessBlock != null) refresh()
        transcriptPollWake.trySend(Unit)
        scope.launch { composer.pollComposer() }
    }

    fun loadOlderHistory() {
        if (olderHistory?.isActive == true) return
        olderHistory = intents.submit { readOlderHistory() }
    }

    private suspend fun readOlderHistory() {
        val current = snapshot ?: return
        val cursor = current.olderCursor ?: return
        val paging = mutableState.value.transcript.historyPaging ?: return
        if (paging.requiresRefresh) return
        mutableState.updateTranscript {
            it.copy(historyPaging = paging.copy(loadingOlder = true, olderFailure = null))
        }
        try {
            val page = readTranscriptWindow(current.conversation.runtimeId, current.conversation.id, cursor)
            if (snapshot?.olderCursor != cursor) return
            if (page == null || page.snapshot.olderCursor == cursor) {
                markOlderHistoryExpired()
            } else if (!merge(page.snapshot, current)) {
                requestTranscriptRefresh()
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (snapshot?.olderCursor != cursor) return
            if (error is BindingException.Diagnostic && error.failureClass == FailureClass.STALE) {
                markOlderHistoryExpired()
            } else mutableState.updateTranscript {
                it.copy(
                    historyPaging = it.historyPaging?.copy(olderFailure = L10n.text("无法读取更早消息：{value}", error.describe())),
                )
            }
        } finally {
            if (snapshot?.olderCursor == cursor) {
                mutableState.updateTranscript {
                    it.copy(historyPaging = it.historyPaging?.copy(loadingOlder = false))
                }
            }
        }
    }

    private fun markOlderHistoryExpired() {
        mutableState.updateTranscript {
            it.copy(
                historyPaging = it.historyPaging?.copy(olderFailure = L10n.text("历史分页已失效"), requiresRefresh = true),
            )
        }
    }

    fun refresh() {
        val existing = target as? ConversationTarget.Existing ?: return
        if (mutableState.value.refreshing) return
        logLoad("conversation_refresh_start")
        val started = SystemClock.elapsedRealtime()
        mutableState.update { it.copy(refreshing = true, failure = null, transcript = it.transcript.copy(failure = null)) }
        intents.submit {
            try {
                readConversation(existing, refreshSource = true)
            } finally {
                val remaining = actionFeedbackRemaining(started, SystemClock.elapsedRealtime())
                if (remaining > 0) {
                    scope.launch {
                        delay(remaining)
                        mutableState.update { it.copy(refreshing = false) }
                    }
                } else mutableState.update { it.copy(refreshing = false) }
            }
        }
    }

    private suspend fun readConversation(
        existing: ConversationTarget.Existing,
        refreshSource: Boolean = false,
        preferSnapshot: Boolean = false,
    ) = coroutineScope {
        val request = ++conversationRead
        val before = snapshot
        val runtime = before?.conversation?.runtimeId ?: existing.runtimeId
        val isCurrent = { request == conversationRead && snapshot === before && !mutableState.value.busy }
        val initialComposer = if (before == null) composer.initialDirectory(this) else null
        var initialRead: SnapshotResult? = null
        val failurePrefix = if (before == null) L10n.text("无法打开会话") else L10n.text("刷新会话失败")
        try {
            // 宿主正在执行这一轮时不提供首个历史页。列表只提示首读顺序，
            // 正文、操作权限和停止目标仍全部使用宿主返回的快照。
            if (preferSnapshot) logLoad("conversation_live_open")
            if (before == null && !preferSnapshot) {
                val page = readTranscriptWindow(runtime, existing.conversationId, null)
                if (!isCurrent()) return@coroutineScope
                if (page != null) {
                    check(merge(page.snapshot, null)) { L10n.text("设备返回的会话消息无法校验") }
                    logLoad("conversation_history_page_received")
                    mutableState.update { it.copy(loading = false, composer = it.composer.copy(waitingForHistory = true)) }
                    requestTranscriptRefresh()
                    composer.synchronizeComposer(
                        initialUpdate = initialComposer,
                        initialRead = SnapshotResult(page.snapshot, page.composerTargetBasis),
                    )
                    return@coroutineScope
                }
            }
            val result = if (refreshSource && before != null) {
                io(NativeOperation.CONVERSATION_READ) { it.openConversation(runtime, existing.conversationId) }
            } else {
                observe("transcript-full") { it.readConversation(runtime, existing.conversationId) }
            }
            logLoad("conversation_snapshot_received")
            if (isCurrent()) {
                val delivered = result.snapshot ?: error(L10n.text("设备没有返回会话"))
                merge(delivered, before)
                if (snapshot == null) error(L10n.text("设备返回的会话消息无法校验"))
                mutableState.updateTranscript { it.readSucceeded() }
                if (snapshot === delivered) {
                    initialRead = result
                    if (before == null && delivered.actions.inputAccess == InputAccess.CHECKING_CONTROL) {
                        logLoad("conversation_input_access_checking")
                    }
                    if (before == null) {
                        logLoad(if (delivered.actions.canSend) "conversation_initial_send_allowed" else "conversation_initial_send_blocked")
                    }
                    if (!delivered.actions.canSend || mutableState.value.running) transcriptPollWake.trySend(Unit)
                }
                if (refreshSource) logLoad("conversation_refresh_received")
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (refreshSource) logLoad("conversation_refresh_failed")
            if (isCurrent()) {
                if (refreshSource && before != null) {
                    mutableState.update { it.copy(failure = L10n.text("{0}：{1}", failurePrefix, error.describe())) }
                } else {
                    reportTranscriptReadFailure(error, failurePrefix)
                }
            }
        } finally {
            if (request == conversationRead) mutableState.update { it.copy(loading = false) }
        }
        if (request != conversationRead) {
            initialComposer?.cancel()
            return@coroutineScope
        }
        if (snapshot == null) initialComposer?.cancel()
        composer.synchronizeComposer(initialUpdate = initialComposer, initialRead = initialRead)
    }

    private fun reportTranscriptReadFailure(error: Exception, prefix: String? = null) {
        mutableState.updateTranscript { it.readFailed(error, prefix) }
    }

    internal fun apply(result: SnapshotResult, requestedFrom: DeliveredSnapshot?) {
        result.snapshot?.let { merge(it, requestedFrom) }
    }

    internal suspend fun receiveTranscript(work: suspend () -> SnapshotResult) {
        val requestedFrom = snapshot
        apply(work(), requestedFrom)
    }

    private fun merge(
        next: DeliveredSnapshot,
        requestedFrom: DeliveredSnapshot?,
        outgoing: OutgoingMessage? = mutableState.value.outgoing,
        justAcknowledged: Boolean = false,
    ): Boolean {
        val previous = snapshot
        if (!transcript.install(next, requestedFrom)) return false
        if (previous?.conversation?.id == next.conversation.id) {
            reading.preserveAnsweredWork(mutableState.value.transcript.entries, transcript.entries())
        }
        mutableState.update { state ->
            val composerState = composer.run { state.withRuntime(selectedRuntimeId()) }
            transcript.project(
                composerState.copy(
                    composer = composerState.composer.copy(
                        ready = composerState.composer.ready && previous?.contextRuntimeId == next.contextRuntimeId,
                    ),
                    transcript = composerState.transcript.copy(
                        observationCursor = if (previous?.conversation?.id == next.conversation.id &&
                            previous?.contextRuntimeId == next.contextRuntimeId) state.transcript.observationCursor else 0uL,
                        observationFailure = state.transcript.observationFailure?.takeIf {
                            previous?.conversation?.id == next.conversation.id && previous?.contextRuntimeId == next.contextRuntimeId
                        },
                        historyPaging = next.olderCursor?.let { cursor ->
                            state.transcript.historyPaging?.takeIf {
                                cursor == previous?.olderCursor && !state.refreshing
                            } ?: HistoryPagingState(hasOlder = true, olderCursor = cursor)
                        },
                    ),
                ),
                outgoing,
                justAcknowledged,
            )
        }
        val conversation = next.conversation
        val nativeId = (target as? ConversationTarget.Existing)?.takeIf { it.conversationId == conversation.id }?.nativeId
        target = ConversationTarget.Existing(next.contextRuntimeId, conversation.id, conversation.title.localizedText, nativeId)
        // Access can return without a new message or a composer revision.
        if (previous != null && previous.actions.inputAccess != InputAccess.EDITABLE &&
            next.actions.inputAccess == InputAccess.EDITABLE && !mutableState.value.readyForNewTurn
        ) requestComposerRefresh()
        backgroundTasks.onTranscriptChanged(
            runtimeChanged = previous != null && previous.contextRuntimeId != next.contextRuntimeId,
            turnFinished = previous?.runState == RunState.RUNNING && next.runState != RunState.RUNNING,
            refreshing = mutableState.value.refreshing,
        )
        return true
    }

    internal suspend fun refreshQueueProjection(): Boolean {
        val current = snapshot ?: return false
        return try {
            val refreshed = readFullTranscript(current) ?: return false
            merge(refreshed, current)
            !transcript.needsFullSnapshot
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            requestTranscriptRefresh()
            false
        }
    }

    internal fun markOutgoingUnconfirmed(id: String) = mutableState.update { it.markOutgoingUnconfirmed(id) }

    internal fun acceptOutgoing(result: SnapshotResult?, requestedFrom: DeliveredSnapshot?) {
        val accepted = if (result?.submissionReceipt is SubmissionReceipt.Queued) null else
            mutableState.value.outgoing?.copy(acknowledged = true, unconfirmed = false, submittedMessageId = result?.submittedMessageId)
        val incoming = result?.snapshot
        if (incoming != null) {
            merge(incoming, requestedFrom, accepted, justAcknowledged = true)
            if (snapshot === incoming) return
        }
        mutableState.update { it.copy(outgoing = transcript.reconcile(accepted, justAcknowledged = true)) }
    }

    fun loadPayload(messageId: String) {
        val current = snapshot ?: return
        val stamp = transcript.message(messageId)?.stamp ?: return
        val request = PayloadRequest(current.cursor.generation, stamp)
        if (mutableState.value.transcript.payloadRequests[messageId] == request) return
        mutableState.updateTranscript { it.copy(payloadRequests = it.payloadRequests + (messageId to request)) }
        scope.launch {
            var failure: String? = null
            try {
                val loaded = io(NativeOperation.CONVERSATION_READ) {
                    it.messagePayloads(current.contextRuntimeId, current.conversation.id, listOf(messageId))
                }
                if (transcript.installPayloads(current, loaded)) {
                    mutableState.updateTranscript { it.copy(entries = transcript.entries()) }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                failure = error.describe()
            } finally {
                mutableState.updateTranscript { it.finishPayload(messageId, request, failure) }
            }
        }
    }

    internal fun act(
        outgoing: OutgoingMessage? = null,
        submittingFollowUp: FollowUpSubmission? = null,
        turnSubmission: Boolean = false,
        onFailure: ((String) -> Unit)? = null,
        body: suspend () -> Unit,
    ) {
        if (turnSubmission) {
            mutableState.update { it.beginTurnSubmission(outgoing, submittingFollowUp) }
            if (outgoing != null || mutableState.value.pendingInput != null) composer.cacheComposer()
        }
        intents.submit {
            mutableState.update { it.copy(busy = true, failure = null, submittingFollowUp = submittingFollowUp) }
            try {
                body()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                val failure = error.describe()
                if (onFailure != null) onFailure(failure) else mutableState.update { it.copy(failure = failure) }
            } finally {
                mutableState.update { it.finishAction(turnSubmission) }
                requestTranscriptRefresh()
                // The last directory push can precede the receipt. Never drop this check
                // when a save or a pre-send directory read still holds the composer lock.
                if (turnSubmission && polling?.isActive == true) requestComposerRefresh()
                else if (turnSubmission) scope.launch { composer.synchronizeComposer() }
                else if (currentCoroutineContext().isActive) composer.pollComposer()
            }
        }
    }
}
