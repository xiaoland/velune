package app.velune.android.preview

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import app.velune.android.ConversationActions
import app.velune.android.ComposerActions
import app.velune.android.TurnActions
import app.velune.android.QueueDeliveryActions
import app.velune.android.ExecutionSettingsChoices
import app.velune.android.TranscriptActions
import app.velune.android.BackgroundTaskActions
import app.velune.android.CollaborationActions
import app.velune.android.ConversationContent
import app.velune.android.ConversationHeader
import app.velune.android.ConversationState
import app.velune.android.ComposerState
import app.velune.android.TranscriptState
import app.velune.android.ConversationTarget
import app.velune.android.ConversationConnection
import app.velune.android.ConversationQuotaKey
import app.velune.android.ConversationQuotaSource
import app.velune.android.ComposerFileUpload
import app.velune.android.FailureDetailsDialog
import app.velune.android.HistoryEditExecution
import app.velune.android.HistoryEditActions
import app.velune.android.HistoryEditAttachmentContent
import app.velune.android.HistoryEditOptions
import app.velune.android.HistoryEditResult
import app.velune.android.HistoryEditReview
import app.velune.android.NewConversationDestination
import app.velune.android.NewSessionContext
import app.velune.android.QueueActions
import app.velune.android.L10n
import app.velune.android.QueueResult
import app.velune.android.TranscriptEntry
import app.velune.android.canStartConversation
import app.velune.android.installWithdrawnDraft
import app.velune.android.lastPathComponent
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.composerAttachmentSizeIssue
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.MessagePayload
import app.velune.bindings.application.NewConversationChoice
import app.velune.bindings.application.NextTurnInput
import app.velune.bindings.application.RuntimeTypeDescriptor
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.application.resolveNextTurn
import app.velune.bindings.conversation.BackgroundTaskStatus
import app.velune.bindings.conversation.EditPlacement
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.QueuedMessageEditContext
import app.velune.bindings.conversation.QueueSteerAvailability
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.RuntimeRetry
import app.velune.bindings.conversation.RuntimeInteractionReply
import app.velune.bindings.conversation.RuntimeKind
import app.velune.bindings.conversation.ToolState
import app.velune.bindings.conversation.TurnOutcome
import app.velune.bindings.conversation.TurnSettings
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.launch

internal enum class HistoryEditPreview { DEFAULT, ATTACHMENTS, CONFLICT, FORK_ONLY, REMOVED }

internal class PreviewConversation(
    initialPeer: String,
    initial: ConversationState,
    initialTarget: ConversationTarget.New? = null,
    private val historyEditPreview: HistoryEditPreview = HistoryEditPreview.DEFAULT,
    private val chatAttachments: app.velune.android.ChatAttachmentActions? = null,
    initialConnection: ConversationConnection = ConversationConnection(),
    private val quotaPreview: QuotaPreview? = null,
    private val afterRefresh: (ConversationState) -> ConversationState = { it },
) {
    private var connection by mutableStateOf(initialConnection)
    private var peer by mutableStateOf(initialPeer)
    private var target by mutableStateOf(initialTarget)
    private val deviceAttachments = mutableMapOf<String, List<ComposerAttachment>>()
    private val choices = mutableMapOf<Pair<String, String>, TurnChoice>()
    private val queuedUploads = mutableMapOf<String, ComposerAttachment>()
    private var editConflictSimulated = false
    private var state by mutableStateOf(withRuntime(initial, initialTarget?.runtimeId ?: initial.contextRuntimeId))

    private fun withRuntime(current: ConversationState, runtime: String): ConversationState {
        val catalog = PreviewFixtures.runtimeOptions(runtime)
        val choice = choices[peer to runtime]
        val harnesses = PreviewFixtures.device(peer).second.enabledHarnesses
        val turnSettings = current.transcript.entries.filterIsInstance<TranscriptEntry.Work>().mapNotNull { it.settings }
        val latest = turnSettings.lastOrNull { it.runtimeId == runtime }
        val next = resolveNextTurn(NextTurnInput(
            runtimeId = runtime,
            runtimeType = null,
            providers = emptyList(),
            catalog = app.velune.bindings.application.RuntimeModelCatalog(lastGood = app.velune.bindings.application.RuntimeModelKnown(catalog.models, 0L, true)),
            turnSettings = turnSettings,
            conversationRuntimeId = current.contextRuntimeId,
            kept = choice,
            newConversation = NewConversationChoice.LastChosen,
        ))
        return current.copy(
            execution = current.execution.copy(
                canSwitch = current.conversation != null && harnesses.size > 1,
                selectedRuntimeId = runtime,
                explicitTurnChoice = choice,
                nextTurn = next.copy(
                    runtimeType = when (runtime) {
                        "claude" -> RuntimeKind.CLAUDE_CODE
                        "codex" -> RuntimeKind.CODEX166
                        "pi" -> RuntimeKind.PI
                        else -> null
                    },
                    permissionModes = catalog.permissions,
                    currentPermissionMode = catalog.permissions.firstOrNull { it.id == latest?.permissionMode },
                    permissionMode = catalog.permissions.firstOrNull { it.id == choice?.permissionMode }
                        ?: catalog.permissions.firstOrNull { it.id == latest?.permissionMode },
                ),
            ),
        )
    }

    private fun selectRuntime(runtime: String) {
        val listing = PreviewFixtures.device(peer).second
        if (listing.enabledHarnesses.none { it.id == runtime }) return
        state = withRuntime(state, runtime)
    }

    private fun changeChoice(change: (TurnChoice) -> TurnChoice) {
        val runtime = state.execution.selectedRuntimeId
        val key = peer to runtime
        choices[key] = change(choices[key] ?: TurnChoice())
        state = withRuntime(state, runtime)
    }

    private fun selectDestination(destination: NewConversationDestination): Boolean {
        val current = target ?: return false
        val (nextPeer, runtime) = destination
        if (nextPeer != peer) {
            deviceAttachments[peer] = state.composer.attachments
            peer = nextPeer
            state = state.copy(
                composer = state.composer.copy(attachments = deviceAttachments[nextPeer].orEmpty()),
            )
        }
        target = destination.target(current.draftId)
        state = withRuntime(state, runtime)
        return true
    }

    @Composable
    fun Content(gallery: PreviewGallery) {
        val (device, listing) = PreviewFixtures.device(peer)
        val summary = state.conversation
        val currentTarget = target
        var showingProblem by remember { mutableStateOf(false) }
        val header = ConversationHeader(
            title = summary?.title?.displayText() ?: "新会话",
            harness = listing.harnessLabels[state.contextRuntimeId],
            device = device.name,
            project = listing.conversations.firstOrNull { it.conversation.id == summary?.id }?.project
                ?.let(listing::projectName),
            nativeId = summary?.id,
            connection = connection,
        )
        val newSession = currentTarget?.let { NewSessionContext(peer, it, PreviewFixtures.listings, ::selectDestination) }
        val quota = remember(summary?.id, peer) {
            if (quotaPreview == null || summary == null) null else ConversationQuotaSource(
                ConversationQuotaKey(peer, summary.runtimeId, null, summary.id), emptyFlow(),
            ) { refresh ->
                if (refresh) delay(if (quotaPreview == QuotaPreview.ACCEPTANCE) 1_300L else FEEDBACK_DELAY_MS)
                quotaPreview.read(refresh)
            }
        }
        ConversationContent(
            header = header,
            sessionMenu = previewSessionPage(peer, device.name, listing, summary, gallery::back) {
                state = state.copy(conversation = it)
            },
            state = state.copy(stopTarget = stopTarget()),
            actions = ConversationActions(
                back = gallery::back,
                openProblems = if (connection.terminal != null) ({ showingProblem = true }) else null,
                composer = ComposerActions(
                    editDraft = { state = state.copy(composer = state.composer.copy(draft = it)) },
                    recoverInput = { entry ->
                        state = state.copy(composer = state.composer.copy(draft = entry.summary,
                            drafts = state.composer.drafts.filterNot { it.inputId == entry.inputId }))
                        true
                    },
                    addAttachments = { addAttachments(gallery, it) },
                    removeAttachment = { id ->
                        state = state.copy(
                            composer = state.composer.copy(
                                attachments = state.composer.attachments.filterNot { it.id == id },
                            ),
                        )
                    },
                    turns = TurnActions(
                        send = ::submit,
                        queue = ::queue,
                        steer = ::steer,
                        resumeTurn = ::resume,
                        stop = ::stop,
                        reply = ::answerApproval,
                        compact = {
                            val id = previewId()
                            val message = PreviewFixtures.textEntry(id, MessageRole.ASSISTANT, "已压缩会话上下文。")
                            state = state.copy(
                                transcript = state.transcript.copy(entries = state.transcript.entries + message),
                            )
                        },
                        setConversationHandoff = {},
                    ),
                    delivery = QueueDeliveryActions(
                        resumeQueue = ::resumeQueue,
                        resolveQueuedDelivery = { item, retry ->
                            if (retry) sendQueued(item)
                            else state = state.copy(
                                queue = state.queue.copy(
                                    messages = state.queue.messages.filterNot { it.id == item.id },
                                    pause = null,
                                ),
                            )
                        },
                        queueActions = QueueActions(
                            submit = { id, operation, done ->
                                state = state.copy(
                                    queue = state.queue.copy(
                                        changesInProgress = state.queue.changesInProgress + id,
                                    ),
                                )
                                gallery.scope.launch {
                                    delay(FEEDBACK_DELAY_MS)
                                    val result = changeQueued(id, operation)
                                    state = state.copy(
                                        queue = state.queue.copy(
                                            changesInProgress = state.queue.changesInProgress - id,
                                        ),
                                    )
                                    done(result)
                                }
                            },
                            executionOptions = { runtime -> historyEditOptions(runtime, null) },
                            upload = { name, bytes ->
                                ComposerAttachment(previewId(), name, bytes.size.toULong()).also { queuedUploads[it.id] = it }
                            },
                        ),
                    ),
                ),
                execution = ExecutionSettingsChoices(
                    selectRuntime = ::selectRuntime,
                    select = { model -> changeChoice { it.copy(model = model) } },
                    selectEffort = { effort -> changeChoice { it.copy(effort = effort) } },
                    selectPermissionMode = { mode -> changeChoice { it.copy(permissionMode = mode) } },
                    loadComposerCatalog = {},
                ),
                history = TranscriptActions(
                    load = ::loadTranscriptOutput,
                    refresh = {
                        state = state.copy(refreshing = true)
                        gallery.scope.launch {
                            delay(FEEDBACK_DELAY_MS)
                            state = afterRefresh(state).copy(refreshing = false)
                        }
                    },
                    loadOlderHistory = {
                        if (state.transcript.historyPaging?.hasOlder == true) state = state.copy(
                            transcript = state.transcript.copy(
                                entries = PreviewFixtures.completedTurn("older-find", "请补充列表的 Key 稳定性。", "已记录第一轮 key 方案。") + state.transcript.entries,
                                historyPaging = state.transcript.historyPaging?.copy(hasOlder = false),
                            ),
                        )
                    },
                    retryConnection = { connection = ConversationConnection() },
                    historyEdit = HistoryEditActions(
                        review = { id, refresh ->
                            if (refresh) delay(FEEDBACK_DELAY_MS)
                            val index = messageIndex(id)
                            HistoryEditReview(
                                (state.transcript.entries.getOrNull(index) as? TranscriptEntry.Message)?.message,
                                state.transcript.editable[id],
                                null,
                                "会话由另一客户端控制".takeIf { historyEditPreview == HistoryEditPreview.FORK_ONLY },
                                state.contextRuntimeId,
                                (state.transcript.entries.getOrNull(index + 1) as? TranscriptEntry.Work)?.settings,
                            )
                        },
                        executionOptions = ::historyEditOptions,
                        readAttachment = { review, index ->
                            val file = review.message?.blocks?.get(index) as DeliveredBlock.File
                            when (index) {
                                2 -> delay(120_000)
                                3 -> error("原文件不可用")
                            }
                            HistoryEditAttachmentContent(lastPathComponent(file.path), byteArrayOf(1))
                        },
                        submit = { submission, done ->
                            if (historyEditPreview == HistoryEditPreview.REMOVED && !editConflictSimulated) {
                                editConflictSimulated = true
                                val id = submission.messageId
                                state = state.copy(
                                    transcript = state.transcript.copy(
                                        editable = state.transcript.editable - id,
                                        entries = state.transcript.entries.filterNot { it.key == id },
                                    ),
                                )
                                done(HistoryEditResult.HistoryChanged)
                            } else if (historyEditPreview == HistoryEditPreview.CONFLICT && !editConflictSimulated) {
                                editConflictSimulated = true
                                val id = submission.messageId
                                val updated = checkNotNull(state.transcript.editable[id]).copy(
                                    revision = "preview/new-revision", followingTurns = 3u,
                                )
                                state = state.copy(
                                    transcript = state.transcript.copy(
                                        editable = state.transcript.editable + (id to updated),
                                        entries = state.transcript.entries + PreviewFixtures.completedTurn("concurrent", "复核发布顺序。", "发布顺序已核对。"),
                                    ),
                                )
                                done(HistoryEditResult.HistoryChanged)
                            } else {
                                val replacement = editMessage(gallery, submission.messageId, submission.text,
                                    submission.placement, submission.execution)
                                done(HistoryEditResult.Applied(replacement))
                            }
                        },
                    ),
                    forkConversation = { id, complete -> forkAt(gallery, id); complete(true) },
                    chatAttachments = chatAttachments,
                ),
                background = BackgroundTaskActions(
                    refreshBackgroundTasks = {
                        if (!state.backgroundTasks.loading) {
                            state = state.copy(backgroundTasks = state.backgroundTasks.copy(loading = true))
                            gallery.scope.launch {
                                delay(FEEDBACK_DELAY_MS)
                                state = state.copy(backgroundTasks = state.backgroundTasks.copy(loading = false))
                            }
                        }
                    },
                    loadBackgroundTaskOutput = { loadBackgroundTaskOutput(gallery, it) },
                    stopBackgroundTask = { stopBackgroundTask(gallery, it) },
                ),
                collaboration = CollaborationActions(
                    stopSubAgents = { state = state.copy(collaboration = state.collaboration.copy(canStopSubAgents = false)) },
                    findLinkedConversation = { id ->
                        val linked = checkNotNull(PreviewFixtures.linkedConversation(id, summary?.id)?.conversation)
                        ConversationTarget.Existing(linked.runtimeId, linked.id, linked.title.displayText())
                    },
                    openConversation = { linked ->
                        PreviewFixtures.linkedConversation(linked.conversationId, summary?.id)?.let {
                            gallery.openConversation(PreviewConversation(peer, it))
                        }
                    },
                ),
            ),
            newSession = newSession,
            quota = quota,
            listing = listing.copy(
                usageDisplay = if (quotaPreview == QuotaPreview.ACCEPTANCE) gallery.deviceQuotaDisplay.value else listing.usageDisplay,
                conversations = listing.conversations + PreviewFixtures.linkedListings(state),
                active = listing.active + PreviewFixtures.activeSubAgents(state),
            ),
        )
        if (showingProblem) connection.terminal?.let { FailureDetailsDialog(it.text) { showingProblem = false } }
    }

    private fun submit(text: String) {
        val prompt = submittedText(text)
        val runtime = state.execution.selectedRuntimeId
        val next = state.execution.nextTurn ?: return
        val id = previewId()
        val summary = state.conversation ?: PreviewFixtures.summary(
            id, text.lineSequence().firstOrNull()?.take(40)?.ifBlank { null } ?: "附件会话", runtime, target?.cwd,
        )
        val model = next.models.firstOrNull { it.selection == next.model } ?: next.models.firstOrNull { it.isDefault }
        val work = TranscriptEntry.Work(
            "work:$id", emptyList(), null, false, TurnOutcome.COMPLETED,
            settings = TurnSettings(
                runtimeId = runtime, model = model?.name, modelSelection = model?.selection,
                effort = next.effectiveEffort, permissionMode = next.permissionMode?.id,
            ),
        )
        target = null
        state = withRuntime(state.copy(
            conversation = summary,
            outgoing = null,
            failure = null,
            contextRuntimeId = runtime,
            runState = RunState.IDLE,
            controls = state.controls.copy(canResume = false),
            transcript = state.transcript.copy(
                canFork = true,
                entries = state.transcript.entries + PreviewFixtures.completedTurn(id, prompt, "已收到消息，示例执行已完成。", work),
                editable = state.transcript.editable + ("user:$id" to PreviewFixtures.editable("user:$id")),
            ),
            composer = state.composer.copy(draft = "", attachments = emptyList()),
        ), runtime)
    }

    private fun queue(text: String) {
        val attachments = state.composer.attachments.map { "/preview/attachments/${it.name}" }
        state = state.copy(
            queue = state.queue.copy(
                messages = reviewedQueueList(state.queue.messages + QueuedMessage(previewId(), text = text, attachments = attachments,
                    editContext = QueuedMessageEditContext(
                        1uL, state.execution.selectedRuntimeId, state.execution.selection, state.execution.nextTurn?.effectiveEffort, state.execution.explicitTurnChoice?.permissionMode,
                    ),
                )),
            ),
            composer = state.composer.copy(draft = "", attachments = emptyList()),
        )
    }

    private fun changeQueued(id: String, operation: SendQueueOperation): QueueResult {
        val queue = state.queue.messages.toMutableList()
        val index = queue.indexOfFirst { it.id == id }
        if (index < 0) return QueueResult.Conflict(L10n.text("此排队消息已变化，请刷新后重试"))
        val item = queue[index]
        val revision = when (operation) {
            is SendQueueOperation.Replace -> operation.expectedRevision
            is SendQueueOperation.Remove -> operation.expectedRevision
            is SendQueueOperation.Move -> operation.expectedRevision
            is SendQueueOperation.Steer -> operation.expectedRevision
            is SendQueueOperation.Withdraw -> operation.expectedRevision
            else -> return QueueResult.Failed("此场景不提供该操作")
        }
        if (item.editContext?.revision != revision) return QueueResult.Conflict(L10n.text("此排队消息已变化，请刷新后重试"))
        when (operation) {
            is SendQueueOperation.Replace -> {
                queue[index] = item.copy(
                    text = operation.turn.text,
                    attachments = operation.retainedAttachments.map { item.attachments[it.toInt()] } +
                        operation.turn.attachments.mapNotNull { queuedUploads[it.removePrefix("composer:")]?.name },
                    editContext = QueuedMessageEditContext(
                        operation.expectedRevision + 1uL, operation.targetRuntimeId, operation.selection,
                        operation.turn.effort, operation.turn.permissionMode,
                    ),
                )
            }
            is SendQueueOperation.Remove -> queue.removeAt(index)
            is SendQueueOperation.Move -> queue.add(operation.index.toInt().coerceIn(0, queue.size - 1), queue.removeAt(index))
            is SendQueueOperation.Steer -> {
                queue.removeAt(index)
                val message = item.submittedEntry()
                val latestWork = state.transcript.entries.lastOrNull() as? TranscriptEntry.Work
                val entries = if (latestWork?.running == true) state.transcript.entries.dropLast(1) + message + latestWork
                    else state.transcript.entries + message
                state = state.copy(transcript = state.transcript.copy(entries = entries))
            }
            is SendQueueOperation.Withdraw -> {
                queue.removeAt(index)
                val attachments = item.attachments.map { ComposerAttachment(previewId(), lastPathComponent(it), 0uL) }
                val execution = checkNotNull(item.editContext)
                choices[peer to execution.runtimeId] = TurnChoice(execution.selection, execution.effort, execution.permissionMode)
                val drafts = PreviewFixtures.withdrawnDrafts(state.composer, previewId())
                state = withRuntime(state.installWithdrawnDraft(ComposerInputContent(item.text, attachments), drafts), execution.runtimeId)
            }
            else -> error("意外的队列操作")
        }
        val preparation = state.queue.preparation
        if (preparation != null && preparation.queuedMessageId != queue.firstOrNull()?.id) {
            state = state.copy(
                queue = state.queue.copy(
                    preparation = null,
                    wait = null,
                    notice = null,
                    pause = QueuePause.TURN_STOPPED,
                ),
                controls = state.controls.copy(canQueue = false, canCancel = false, canSend = true),
            )
        }
        state = state.copy(
            queue = state.queue.copy(
                messages = reviewedQueueList(queue),
                pause = state.queue.pause.takeIf { queue.isNotEmpty() },
            ),
        )
        return QueueResult.Applied
    }

    private fun reviewedQueueList(messages: List<QueuedMessage>) =
        PreviewFixtures.reviewedQueueList(messages) { item ->
            item.editContext?.let { steerAvailability(it.runtimeId) } ?: steerAvailability(state.contextRuntimeId)
        }

    private fun steerAvailability(runtime: String) = when {
        state.queue.preparation != null -> QueueSteerAvailability.PREPARING_CONTEXT
        !state.controls.canSteer -> QueueSteerAvailability.NO_ACTIVE_TURN
        runtime != state.contextRuntimeId -> QueueSteerAvailability.DIFFERENT_RUNTIME
        else -> QueueSteerAvailability.AVAILABLE
    }

    private fun steer(text: String) {
        val message = PreviewFixtures.textEntry(previewId(), MessageRole.USER, submittedText(text))
        val work = state.transcript.entries.lastOrNull() as? TranscriptEntry.Work
        val entries = if (work?.running == true) state.transcript.entries.dropLast(1) + message + work else state.transcript.entries + message
        state = state.copy(
            transcript = state.transcript.copy(entries = entries),
            composer = state.composer.copy(draft = "", attachments = emptyList()),
        )
    }

    private fun submittedText(text: String, files: List<String> = state.composer.attachments.map { it.name }) =
        (listOf(text) + files.map { "附件：$it" }).filter { it.isNotBlank() }.joinToString("\n")

    private fun QueuedMessage.submittedEntry() =
        PreviewFixtures.textEntry(previewId(), MessageRole.USER, submittedText(text, attachments.map { lastPathComponent(it) }))

    private fun answerApproval(id: String, reply: RuntimeInteractionReply) {
        state = state.copy(interactions = state.interactions.filterNot { it.id == id })
        if (reply is RuntimeInteractionReply.Decision && reply.optionId == "deny") {
            finishWork(TurnOutcome.FAILED, "命令未获批准。")
        }
    }

    private fun stopTarget(): String? =
        if (state.controls.canCancel) "preview-stop:${state.runState}:${state.transcript.entries.lastOrNull()?.key}" else null

    private fun stop(target: String) {
        if (target != stopTarget()) return
        val preparation = state.queue.preparation
        if (preparation != null) {
            state = state.copy(
                controls = state.controls.copy(canCancel = false),
                queue = state.queue.copy(
                    pause = QueuePause.TURN_STOPPED,
                    preparation = preparation.copy(isPreparing = false, canRetrySummary = true),
                ),
            )
        } else if (state.runState == RunState.STOPPING) {
            finishWork(null, "已强制结束运行连接，本轮结果未知。")
        } else {
            finishWork(TurnOutcome.CANCELLED, "示例执行已停止。")
        }
    }

    private fun finishWork(outcome: TurnOutcome?, detail: String) {
        val failed = outcome == TurnOutcome.FAILED
        state = state.copy(
            runState = if (failed) RunState.FAILED else RunState.IDLE,
            controls = state.controls.copy(
                canSend = true,
                canCancel = false,
                canResume = outcome != null && !state.controls.isCompacting,
                canCompact = state.controls.isCompacting,
                isCompacting = false,
                canQueue = false,
                canSteer = false,
            ),
            collaboration = state.collaboration.copy(canStopSubAgents = false),
            queue = state.queue.copy(
                pause = when {
                    state.queue.messages.isEmpty() -> null
                    state.queue.pause != null -> state.queue.pause
                    failed -> QueuePause.TURN_FAILED
                    else -> QueuePause.TURN_STOPPED
                },
            ),
            interactions = emptyList(),
            transcript = state.transcript.copy(
                entries = state.transcript.entries.map { entry ->
                    if (entry !is TranscriptEntry.Work || !entry.running) entry else entry.copy(
                        running = false, outcome = outcome,
                        members = entry.members.map { message ->
                            message.copy(blocks = message.blocks.map { block ->
                                when (block) {
                                    is DeliveredBlock.Tool -> block.copy(state = ToolState.FAILED, output = MessagePayload.Inline(detail))
                                    is DeliveredBlock.RuntimeFailure -> block.copy(retry = RuntimeRetry.Cancelled)
                                    else -> block
                                }
                            })
                        },
                    )
                },
            ),
        )
        state = state.copy(queue = state.queue.copy(messages = reviewedQueueList(state.queue.messages)))
    }

    private fun resume() {
        state = state.copy(
            runState = RunState.RUNNING,
            controls = state.controls.copy(
                canSend = false,
                canCancel = true,
                canResume = false,
                canQueue = true,
                canSteer = true,
            ),
            transcript = state.transcript.copy(
                entries = state.transcript.entries + TranscriptEntry.Work("work:${previewId()}", emptyList(), null, true, null),
            ),
        )
        state = state.copy(queue = state.queue.copy(messages = reviewedQueueList(state.queue.messages)))
    }

    private fun resumeQueue() {
        if (!state.canResumeQueue) return
        sendQueued(state.queue.messages.first())
    }

    private fun sendQueued(item: QueuedMessage) {
        state = state.copy(
            contextRuntimeId = item.editContext?.runtimeId ?: state.contextRuntimeId,
            transcript = state.transcript.copy(entries = state.transcript.entries + item.submittedEntry()),
            queue = state.queue.copy(
                messages = state.queue.messages.filterNot { it.id == item.id },
                pause = null,
            ),
        )
        resume()
    }

    private fun historyEditOptions(runtime: String, settings: TurnSettings?): HistoryEditOptions {
        val catalog = PreviewFixtures.runtimeOptions(runtime)
        val type = RuntimeTypeDescriptor(
            id = when (runtime) {
                "claude" -> RuntimeKind.CLAUDE_CODE
                "codex" -> RuntimeKind.CODEX166
                else -> RuntimeKind.PI
            },
            familyId = runtime, compatibleVersions = "", canRenameConversations = false,
            canDeleteConversations = false, canSideChat = false, launchOptions = false, agentInfo = false,
            sessionOptions = false, nativeAccountQuota = false, runtimeAuthentication = false, remoteResources = false,
            supportedProtocols = emptyList(), supportedProviderProtocols = emptyList(), name = runtime,
            fields = emptyList(), permissionModes = catalog.permissions,
        )
        return HistoryEditOptions("preview", NextTurnInput(
            runtimeId = runtime, runtimeType = type, providers = emptyList(), catalog = app.velune.bindings.application.RuntimeModelCatalog(lastGood = app.velune.bindings.application.RuntimeModelKnown(catalog.models, 0L, true)),
            turnSettings = listOfNotNull(settings?.takeIf { it.runtimeId == runtime }),
            conversationRuntimeId = state.contextRuntimeId, newConversation = NewConversationChoice.LastChosen,
        ))
    }

    private fun editMessage(gallery: PreviewGallery, id: String, text: String, placement: EditPlacement, execution: HistoryEditExecution): String? {
        val index = messageIndex(id)
        if (index < 0) return null
        val prior = state.transcript.entries.take(index)
        if (placement == EditPlacement.FORK) {
            val fork = fork(prior)
            fork.applyEdit(text, execution)
            gallery.openConversation(fork)
            return null
        } else {
            val retainedIds = prior.filterIsInstance<TranscriptEntry.Message>().map { it.message.id }.toSet()
            state = state.copy(
                transcript = state.transcript.copy(
                    entries = prior,
                    editable = state.transcript.editable.filterKeys { it in retainedIds },
                ),
                interactions = emptyList(),
                controls = state.controls.copy(canCancel = false),
            )
            return applyEdit(text, execution)
        }
    }

    private fun applyEdit(text: String, execution: HistoryEditExecution): String {
        val next = execution.next
        val editId = previewId()
        val settings = TurnSettings(next.runtimeId, next.modelName, next.effectiveEffort, next.permissionMode?.id, next.model)
        val details = TranscriptEntry.Work("work:$editId", emptyList(), null, false, TurnOutcome.COMPLETED, settings)
        choices[peer to next.runtimeId] = TurnChoice(next.model, next.effectiveEffort, next.permissionMode?.id)
        state = withRuntime(state.copy(
            transcript = state.transcript.copy(
                entries = state.transcript.entries + PreviewFixtures.completedTurn(editId, text, "已按修改后的消息重新执行。", details),
                editable = state.transcript.editable + ("user:$editId" to PreviewFixtures.editable("user:$editId")),
            ),
            contextRuntimeId = next.runtimeId,
            runState = RunState.IDLE,
            controls = state.controls.copy(canResume = false),
        ), next.runtimeId)
        return "user:$editId"
    }

    private fun forkAt(gallery: PreviewGallery, id: String) {
        val reply = state.transcript.entries.indexOfFirst { it is TranscriptEntry.Message && it.forkUserMessageId == id }
        if (reply >= 0) gallery.openConversation(fork(state.transcript.entries.take(reply + 1)))
    }

    private fun messageIndex(id: String) = state.transcript.entries.indexOfFirst { it is TranscriptEntry.Message && it.message.id == id }

    private fun fork(entries: List<TranscriptEntry>): PreviewConversation {
        val original = checkNotNull(state.conversation)
        val retainedIds = entries.filterIsInstance<TranscriptEntry.Message>().map { it.message.id }.toSet()
        return PreviewConversation(peer, ConversationState(
            conversation = PreviewFixtures.summary(previewId(), "${original.title.displayText()}（分叉）", state.contextRuntimeId, original.cwd),
            contextRuntimeId = state.contextRuntimeId,
            transcript = TranscriptState(
                entries = entries,
                editable = state.transcript.editable.filterKeys { it in retainedIds },
                canFork = true,
            ),
            composer = ComposerState(ready = true),
            loading = false,
        ))
    }

    private fun loadTranscriptOutput(id: String) {
        fun load(message: DeliveredMessage) = if (message.id == id) {
            message.copy(blocks = message.blocks.map { block ->
                if (block is DeliveredBlock.Tool && block.output is MessagePayload.Deferred) {
                    block.copy(output = PreviewFixtures.deferredBuildOutput())
                } else block
            })
        } else message
        state = state.copy(
            transcript = state.transcript.copy(
                entries = state.transcript.entries.map { entry ->
                when (entry) {
                    is TranscriptEntry.Message -> entry.copy(message = load(entry.message))
                    is TranscriptEntry.Work -> entry.copy(members = entry.members.map(::load))
                }
            },
            ),
        )
    }

    private fun addAttachments(gallery: PreviewGallery, files: List<suspend () -> ComposerFileUpload>) {
        if (files.isEmpty() || state.composer.uploadingAttachment) return
        state = state.copy(composer = state.composer.copy(uploadingAttachment = true), failure = null)
        gallery.scope.launch {
            try {
                for (read in files) {
                    try {
                        val upload = read()
                        val file = ComposerAttachment(previewId(), upload.name, upload.observedBytes, composerAttachmentSizeIssue(upload.observedBytes))
                        state = state.copy(
                            composer = state.composer.copy(attachments = state.composer.attachments + file),
                        )
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        state = state.copy(failure = error.message ?: "无法读取附件")
                    }
                }
            } finally {
                state = state.copy(composer = state.composer.copy(uploadingAttachment = false))
            }
        }
    }

    private fun loadBackgroundTaskOutput(gallery: PreviewGallery, id: String) {
        val background = state.backgroundTasks
        if (id in background.loadingOutputs || id in background.outputs) return
        state = state.copy(backgroundTasks = background.copy(loadingOutputs = background.loadingOutputs + id))
        gallery.scope.launch {
            delay(FEEDBACK_DELAY_MS)
            val current = state.backgroundTasks
            state = state.copy(backgroundTasks = current.copy(
                loadingOutputs = current.loadingOutputs - id,
                outputs = current.outputs + (id to PreviewFixtures.backgroundOutput(id)),
            ))
        }
    }

    private fun stopBackgroundTask(gallery: PreviewGallery, id: String) {
        val background = state.backgroundTasks
        if (id in background.stoppingIds) return
        state = state.copy(backgroundTasks = background.copy(stoppingIds = background.stoppingIds + id))
        gallery.scope.launch {
            delay(FEEDBACK_DELAY_MS)
            val current = state.backgroundTasks
            val tasks = current.list
            state = state.copy(backgroundTasks = current.copy(
                stoppingIds = current.stoppingIds - id,
                list = tasks?.copy(tasks = tasks.tasks.map { task ->
                    if (task.id == id) task.copy(status = BackgroundTaskStatus.CANCELLED, canStop = false) else task
                }),
            ))
        }
    }

    companion object {
        private const val FEEDBACK_DELAY_MS = 450L
        private fun previewId() = UUID.randomUUID().toString()

        fun newSession(preferredPeer: String?): PreviewConversation {
            val available = PreviewFixtures.listings.filter { it.canStartConversation() }
            val (device, listing) = available.firstOrNull { it.first.peerId == preferredPeer } ?: available.first()
            val harness = listing.enabledHarnesses.first().id
            return PreviewConversation(
                device.peerId,
                PreviewFixtures.newConversation(),
                ConversationTarget.New(harness, listing.workingDirectoryProjects[harness]?.firstOrNull()?.directories?.firstOrNull()),
            )
        }
    }
}
