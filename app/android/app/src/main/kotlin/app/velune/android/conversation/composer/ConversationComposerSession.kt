package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerDraftSource
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerInputOperation
import app.velune.bindings.application.ComposerInputState
import app.velune.bindings.application.ComposerInputUpdate
import app.velune.bindings.application.ComposerSubmissionReceipt
import app.velune.bindings.application.ComposerSubmissionRegistration
import app.velune.bindings.application.ComposerTarget
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.ComposerTargetRequest
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.application.composerDraftsForContext
import app.velune.bindings.application.draftConversationId
import app.velune.bindings.conversation.ModelSelection
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
internal class ConversationComposerSession(
    private val conversation: ConversationModel,
    initialDraft: String?,
) {
    private val hub get() = conversation.hub
    private val peer get() = conversation.peer
    private val scope get() = conversation.scope
    private val state get() = conversation.mutableState
    private val target get() = conversation.target
    private val snapshot get() = conversation.snapshot
    private val transfersText = initialDraft != null
    private val draft = ComposerDraft()
    private var composerOwner: String? = null
    val ownerForDelivery: String? get() = composerOwner
    var composerRevision: ULong? = null
        private set
    private val selection = ComposerTargetSelection()
    val creation = ConversationCreation(conversation, selection)
    private var composerCacheBlocked = false
    private var composerLoaded = false
    private var awaitingQueueWithdrawal = false
    private val composerLock = Mutex()
    private val submissionChecks = SubmissionChecks(conversation)
    private var pendingImports: List<RetainedComposerInput> = emptyList()
    private val catalog = ComposerModelCatalog(scope) { request, mode ->
        val id = snapshot?.conversation?.id ?: (target as? ConversationTarget.Existing)?.conversationId
        hub.requests.read(peer, NativeOperation.CONFIGURATION_READ, id) {
            it.runtimeModelObservation(request.runtimeId, request.conversationId, request.projectId, request.modelId, mode)
        }
    }
    private var composerSave: Job? = null
    val savingDraft: Boolean get() = draft.pending ||
        composerSave?.isActive == true
    val composerKey: String get() = peer + "/" + (composerConversationId() ?: "new")
    init {
        runCatching { hub.drafts.read(composerKey) }
            .onSuccess { saved -> saved?.let(::restoreComposer) }
            .onFailure { error ->
                composerCacheBlocked = true
                state.updateComposer { it.copy(failure = composerError(error)) }
            }
        if (initialDraft != null && initialDraft != state.value.composer.draft) {
            val destinationInput = content()
            if (destinationInput.text.isNotEmpty()) {
                pendingImports = pendingImports + RetainedComposerInput(destinationInput)
            }
            editDraft(initialDraft)
        }
    }
    fun retargetableNewSession(): ConversationTarget.New? =
        (target as? ConversationTarget.New)?.takeIf {
            !state.value.busy && !state.value.submittingTurn && !state.value.composer.uploadingAttachment &&
                !state.value.execution.switchingRuntime && creation.pending == null
        }
    fun updateNewSession(next: ConversationTarget.New) {
        val previous = retargetableNewSession() ?: return
        if (next.runtimeId != previous.runtimeId) {
            selection.clearBasis()
            catalog.invalidateModels()
            state.update { it.withRuntime(next.runtimeId) }
        }
        conversation.retarget(next)
        if (next.runtimeId != previous.runtimeId) scope.launch { pollComposer() }
        else if (next.projectId != previous.projectId || next.nativeProject != previous.nativeProject) {
            catalog.invalidateModels()
            composerOwner?.let { publishComposerChoices(it) }
            loadComposerCatalog()
        }
    }
    fun selectedRuntimeId(): String =
        choicesForExecution().runtimeId ?: snapshot?.contextRuntimeId ?: target.runtimeId
    fun ConversationState.withRuntime(runtime: String) = if (runtime == execution.selectedRuntimeId) this else
        copy(
            execution = execution.copy(
                selectedRuntimeId = runtime,
                nextTurn = null,
                explicitTurnChoice = null,
                firstTurnChoices = null,
                catalogModels = emptyList(),
                modelObservation = null,
                modelCatalogNote = null,
                providers = emptyList(),
                loadingModelCatalog = false,
                modelCatalogFailure = null,
            ),
            composer = composer.copy(ready = false),
        )

    fun selectRuntime(runtimeId: String) {
        val current = state.value
        val owner = composerOwner ?: return
        if (!current.canEditDraft || !current.execution.canSwitch || current.submittingTurn || current.execution.switchingRuntime) {
            return
        }
        if (current.execution.selectedRuntimeId == runtimeId && current.composer.ready) return
        state.updateExecution { it.copy(switchingRuntime = true) }
        scope.launch {
            try {
                composerLock.withLock {
                    val latest = state.value
                    if (composerOwner != owner || !latest.canEditDraft || !latest.execution.canSwitch) return@withLock
                    selection.chooseRuntime(owner, runtimeId)
                    catalog.invalidateModels()
                    state.update {
                        it.withRuntime(runtimeId).copy(composer = it.composer.copy(ready = false, failure = null))
                    }
                    cacheComposer()
                }
                synchronizeComposer()
            } finally {
                state.updateExecution { it.copy(switchingRuntime = false) }
            }
        }
    }

    private fun updateTurnChoice(pickedModel: Boolean = false, transform: (TurnChoice) -> TurnChoice) {
        val current = state.value
        if (!current.executionSettings().canEdit || current.execution.nextTurn == null) return
        val runtime = selectedRuntimeId()
        val owner = composerOwner ?: return
        val previous = current.execution.explicitTurnChoice ?: TurnChoice()
        selection.chooseTurn(owner, runtime, transform(previous), pickedModel)
        publishComposerChoices(owner)
        cacheComposer()
        // 已就绪的同一会话按用户看到的版本写入。另一端抢先修改时由宿主拒收，
        // 后续目录推送照常核对。切换执行端和配置尚未就绪时仍须先读。
        if (target is ConversationTarget.Existing && state.value.inputReady) {
            scope.launch { persistComposer() }
        } else scope.launch { synchronizeComposer() }
    }

    fun select(selection: ModelSelection?) = updateTurnChoice(pickedModel = true) {
        it.selectingModel(selection ?: state.value.execution.nextTurn?.defaultModelOverride)
    }
    fun selectEffort(effort: String?) = updateTurnChoice { it.copy(effort = effort) }
    fun selectPermissionMode(modeId: String?) = updateTurnChoice { it.copy(permissionMode = modeId) }
    fun pendingClear() = draft.pendingClear()
    fun queued(original: ComposerState) {
        if (content() != original.content) return
        state.updateComposer { it.copy(draft = "", attachments = emptyList()) }
        composerChanged()
    }
    fun editDraft(text: String) {
        if (!state.value.canEditDraft) return
        state.updateComposer { it.copy(draft = text) }
        composerChanged()
    }
    fun recoverInput(inputId: String): Boolean {
        if (!state.value.canUseRetainedDraft) return false
        conversation.act {
            composerLock.withLock {
                saveComposer()
                val owner = checkNotNull(composerOwner)
                val context = targetContext(owner)
                val directory = checkNotNull(conversation.io(NativeOperation.CONVERSATION_WRITE) {
                    it.manageComposerInputs(ComposerInputOperation.SelectDraft(context, inputId))
                }.state)
                val selected = directory.draftFor(context)
                val input = checkNotNull(selected.input)
                draft.adopt(input, selected.binding?.revision)
                state.updateComposer { it.copy(draft = input.content.text, attachments = input.content.attachments,
                    drafts = composerDraftsForContext(directory.drafts, context, input.id), followsCodex = false) }
                cacheComposer()
            }
        }
        return true
    }

    private fun sharedDraft(directory: ComposerInputState, owner: String, context: ComposerContextKey): SharedDraftVersion {
        check(directory.ownerId == owner && context == targetContext(owner)) { L10n.text("输入来源已改变，请重新打开会话，输入已保留") }
        return directory.draftFor(context)
    }

    fun removeAttachment(id: String) {
        if (!state.value.canEditDraft || state.value.composer.waitingForHistory) return
        state.updateComposer { it.copy(attachments = it.attachments.filter { file -> file.id != id }) }
        composerChanged()
    }

    fun addAttachments(files: List<suspend () -> ComposerFileUpload>) {
        val current = state.value
        if (files.isEmpty() || current.composer.uploadingAttachment || current.busy || !current.canEditDraft || current.composer.waitingForHistory) return
        state.update { it.copy(composer = it.composer.copy(uploadingAttachment = true), failure = null) }
        scope.launch {
            try {
                val failures = mutableListOf<String>()
                for (read in files) {
                    try {
                        addAttachment(read())
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        failures += error.describe()
                    }
                }
                if (failures.isNotEmpty()) state.update { it.copy(failure = failures.distinct().joinToString("\n")) }
            } finally {
                state.updateComposer { it.copy(uploadingAttachment = false) }
            }
        }
    }

    private suspend fun addAttachment(file: ComposerFileUpload) {
        val attachment = try {
            conversation.io(NativeOperation.CONVERSATION_WRITE) {
                val content = file.content
                if (content == null) it.declareOversizedComposerAttachment(file.name, file.observedBytes)
                else it.uploadComposerAttachment(file.name, content)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            error(L10n.text("无法上传“{0}”：{1}", file.name, error.describe()))
        }
        state.updateComposer { it.copy(attachments = it.attachments + attachment) }
        composerChanged()
    }

    private fun content(): ComposerInputContent = state.value.composer.content

    private fun contentToSave() = draft.submitting ?: content()

    private fun restoreComposer(saved: SavedComposerInput) {
        draft.restore(saved.draft, checkingSubmission = saved.pendingSubmissions.isNotEmpty())
        selection.restore(saved.target)
        composerRevision = saved.directoryRevision
        creation.restore(saved.creation)
        submissionChecks.restore(saved.pendingSubmissions, saved.pendingHistory)
        pendingImports = saved.retainedInputs
        val runtime = selectedRuntimeId()
        state.update { it.withSavedComposer(saved, runtime, selection.turnChoice(runtime, composerOwner)) }
    }

    fun cacheComposer() {
        if (composerCacheBlocked) return
        val composer = state.value.composer
        val savedDraft = draft.snapshot(composer.content) ?: return
        val saved = SavedComposerInput(
            draft = savedDraft,
            target = selection.snapshot(),
            directoryRevision = composerRevision,
            creation = creation.pending,
            retainedInputs = pendingImports,
            pendingSubmissions = submissionChecks.saved,
            pendingHistory = submissionChecks.savedHistory,
        )
        hub.drafts.save(composerKey, saved)
    }

    private fun composerConversationId(): String? = when (val current = target) {
        is ConversationTarget.Existing -> current.conversationId
        is ConversationTarget.New -> current.draftId?.let { draftConversationId(it) }
    }

    private fun composerTargetRequest() = ComposerTargetRequest(snapshot?.conversation?.runtimeId ?: target.runtimeId, composerConversationId())

    private fun choicesForExecution() = selection.executionChoices(newConversation = target is ConversationTarget.New)

    private fun executionPlan(owner: String, runtime: String) = selection.basis?.let { prepared ->
        if (prepared.request != composerTargetRequest() || prepared.ownerId != owner || prepared.input.runtimeId != runtime ||
            snapshot?.let { it.contextRuntimeId != prepared.defaultRuntimeId } == true) return@let null
        hub.telemetry().binding.resolveComposerPlan(prepared, choicesForExecution(), catalog.planningObservation(catalogTarget(runtime)),
            selection.mayReusePreference(owner, runtime))
    }

    private fun catalogTarget(runtime: String): ComposerCatalogTarget {
        val project = (target as? ConversationTarget.New)?.takeIf { it.nativeProject }?.projectId
        val model = selection.basis?.takeIf { it.input.runtimeId == runtime }?.let {
            app.velune.bindings.application.resolveComposerPlan(it, choicesForExecution(), null, selection.mayReusePreference(it.ownerId, runtime))?.claudeCatalogModel
        }
        return ComposerCatalogTarget(runtime, composerConversationId(), project, model)
    }

    private fun catalogFor(runtime: String): List<RuntimeModel>? = catalog.models(catalogTarget(runtime))
    private fun targetContext(owner: String) = composerConversationId()?.let { ComposerContextKey.Conversation(owner, it) } ?: ComposerContextKey.NewConversation
    private fun composerError(error: Throwable) = if (selection.writeFailed) {
        L10n.text("{value}；重新选择以采用当前配置", error.describe())
    } else error.describe()

    private fun reportComposerSyncFailure(error: Exception) {
        val permissionUnavailable = error.isPermissionUnavailable()
        if (permissionUnavailable) selection.clearBasis()
        val disconnected = error.isInterruptedRead() &&
            (error as? BindingException.Diagnostic)?.requestId == null
        val block = remoteAccessBlock(error)
        val recovering = disconnected || block != null || error.isHistoryReadPending()
        state.update {
            it.copy(
                composer = it.composer.copy(
                    ready = disconnected && it.composer.ready,
                    disconnected = disconnected,
                    accessBlock = block,
                    failure = if (recovering) it.composer.failure else composerError(error),
                ),
                execution = it.execution.copy(
                    nextTurn = it.execution.nextTurn.takeUnless { permissionUnavailable },
                ),
            )
        }
    }

    private fun Throwable.isPermissionUnavailable(): Boolean {
        val code = (this as? BindingException.Diagnostic)?.code ?: return false
        return code == "cohub_runtime_offline" || code.startsWith("cohub_capabilities_")
    }

    private fun composerChanged() {
        state.updateComposer { it.copy(followsCodex = false) }
        if (draft.submitting != null) {
            cacheComposer()
            return
        }
        draft.edit(content())
        cacheComposer()
        composerSave?.cancel()
        composerSave = scope.launch {
            delay(250)
            composerSave = null
            persistComposer()
        }
    }
    fun leaving() {
        val waiting = composerSave ?: return
        composerSave = null
        waiting.cancel()
        scope.launch { persistComposer() }
    }
    private suspend fun persistComposer() {
        if (state.value.composer.disconnected || state.value.composer.accessBlock != null) return
        try {
            flushComposer()
            // A successful edit after a sync error is a chance to revalidate the
            // execution settings even when the host directory did not advance.
            if (state.value.composer.failure != null) conversation.requestComposerRefresh()
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            reportComposerSyncFailure(error)
        }
    }
    suspend fun flushComposer() = composerLock.withLock { saveComposer() }

    private suspend fun saveComposer() {
        if (!composerLoaded || awaitingQueueWithdrawal) return
        while (draft.pending) {
            currentCoroutineContext().ensureActive()
            val retry = draft.outstanding != null
            val attempt = draft.prepareWrite(contentToSave()) ?: return
            if (!retry) cacheComposer()
            hub.drafts.awaitSaved()
            if (!withContext(NonCancellable) { commitDraftWrite(attempt) }) return
        }
        if (selection.pending) {
            val owner = composerOwner ?: return
            selection.save { baseline, choices ->
                hub.saveComposerTarget(peer, composerConversationId(), targetContext(owner), baseline, choices)
            }
            publishComposerChoices(owner)
            cacheComposer()
        }
        if (draft.unbound) {
            val owner = composerOwner ?: error(L10n.text("输入来源尚未恢复"))
            val context = targetContext(owner)
            val inputId = draft.input!!.id
            conversation.io(NativeOperation.CONVERSATION_WRITE) { it.manageComposerInputs(ComposerInputOperation.Bind(context, inputId, draft.bindingBaseline)) }
            draft.bound()
            cacheComposer()
        }
    }

    private suspend fun commitDraftWrite(attempt: DraftWrite): Boolean {
        val directory = try {
            checkNotNull(conversation.io(NativeOperation.COMPOSER_SAVE, "draft:${attempt.inputId}:${attempt.expectedRevision}") {
                it.manageComposerInputs(ComposerInputOperation.Save(attempt.inputId, attempt.expectedRevision, attempt.content))
            }.state)
        } catch (error: BindingException.Diagnostic) {
            if (error.failureClass != FailureClass.OUTCOME_UNKNOWN) {
                draft.discardWrite()
                cacheComposer()
            }
            throw error
        }
        if (!scope.isActive) return false
        val saved = checkNotNull(directory.inputs.firstOrNull { it.id == attempt.inputId })
        val visible = contentToSave()
        draft.committed(saved, visible)
        val drafts = composerDraftsForContext(directory.drafts, targetContext(directory.ownerId), saved.id)
        state.updateComposer {
            val content = if (draft.submitting == null && visible == attempt.content) saved.content else it.content
            it.copy(draft = content.text, attachments = content.attachments, drafts = drafts,
                followsCodex = !draft.pending && directory.drafts.any { entry -> entry.inputId == saved.id && entry.source == ComposerDraftSource.CODEX })
        }
        cacheComposer()
        return true
    }

    suspend fun observeTarget(observed: ComposerTarget) {
        if (selection.observe(observed)) {
            val runtime = selectedRuntimeId()
            state.update { it.withRuntime(runtime) }
            hub.settleEditedTarget(peer, composerConversationId(), observed)
        }
    }

    suspend fun acceptEditedTarget(directory: ComposerInputState) {
        composerLock.withLock {
            val actual = directory.targetFor(targetContext(directory.ownerId)) ?: return
            selection.acceptEdited(actual)
            state.update { it.withRuntime(selectedRuntimeId()) }
            cacheComposer()
        }
    }
    fun initialDirectory(requestScope: CoroutineScope): Deferred<Result<ComposerInputUpdate>>? =
        if (!composerCacheBlocked && creation.pending == null) {
            val opening = target
            requestScope.prefetchComposer {
                val update = conversation.readComposerDirectory(null)
                val directory = update.state
                if (directory != null && !transfersText && target === opening && snapshot == null) {
                    val version = directory.draftFor(targetContext(directory.ownerId))
                    draft.openClean(version)?.let { visible ->
                        state.updateComposer { it.copy(draft = visible.text, attachments = visible.attachments) }
                    }
                }
                update
            }
        } else null

    suspend fun withdrawQueued(work: suspend () -> SnapshotResult): SnapshotResult? = composerLock.withLock {
        check(!composerCacheBlocked && !awaitingQueueWithdrawal && !state.value.busy) { L10n.text("输入区暂不可用") }
        state.updateQueue { it.copy(withdrawSyncing = true) }
        try {
            saveComposer()
            val result = try {
                work()
            } catch (error: Exception) {
                if (error.queueFailureCode != "message_delivery_accepted") throw error
                null
            }
            awaitingQueueWithdrawal = true
            composerRevision = null
            state.updateComposer { it.copy(ready = false) }
            result
        } finally {
            if (!awaitingQueueWithdrawal) state.updateQueue { it.copy(withdrawSyncing = false) }
        }
    }

    private fun acceptQueueWithdrawal(directory: ComposerInputState, owner: String, context: ComposerContextKey) {
        val restored = sharedDraft(directory, owner, context)
        val input = checkNotNull(restored.input) { L10n.text("已撤回，草稿暂未同步") }
        val restoredTarget = checkNotNull(directory.targetFor(context)) {
            L10n.text("已撤回，执行设置暂未同步")
        }
        draft.adopt(input, restored.binding?.revision)
        selection.acceptEdited(restoredTarget)
        awaitingQueueWithdrawal = false
        val drafts = composerDraftsForContext(directory.drafts, context, input.id)
        state.update { it.withRuntime(selectedRuntimeId()).installWithdrawnDraft(input.content, drafts) }
        cacheComposer()
    }

    suspend fun pollComposer() {
        refresh(wait = false)
    }

    suspend fun synchronizeComposer(
        initialUpdate: Deferred<Result<ComposerInputUpdate>>? = null,
        initialRead: SnapshotResult? = null,
    ) {
        refresh(wait = true, initialUpdate = initialUpdate, initialRead = initialRead)
    }

    private suspend fun refresh(
        wait: Boolean,
        initialUpdate: Deferred<Result<ComposerInputUpdate>>? = null,
        initialRead: SnapshotResult? = null,
    ): Unit = coroutineScope {
        if (wait) composerLock.lock() else if (!composerLock.tryLock()) return@coroutineScope
        val openingRuntime = (target as? ConversationTarget.New)?.runtimeId
        try {
            if (composerCacheBlocked || state.value.busy || target is ConversationTarget.Existing && snapshot == null) return@coroutineScope
            val openingBasis = if (openingRuntime != null && creation.pending == null && selection.basis == null) {
                val request = composerTargetRequest()
                OpeningBasis(request, prefetchComposer {
                    conversation.observe {
                        it.readComposerTargetBasis(request, ComposerTargetChoices(null, null, emptyList(), false))
                    }
                })
            } else null
            val firstDirectory = if (composerOwner == null && creation.pending == null) {
                initialUpdate?.await()?.getOrThrow() ?: conversation.readComposerDirectory(null)
            } else null
            val owner = composerOwner ?: (firstDirectory?.let { checkNotNull(it.state).ownerId }
                ?: conversation.observe { it.composerOwnerId() }).also { composerOwner = it }
            submissionChecks.refresh { querySubmission(it) }
            creation.complete(owner)
            val refresh = ComposerRefresh(owner, composerTargetRequest())
            val baseline = composerRevision ?: 0uL
            val update = firstDirectory ?: conversation.readComposerDirectory(composerRevision.takeIf { pendingImports.isEmpty() })
            if (refresh.request != composerTargetRequest()) return@coroutineScope
            val directory = update.state
            if (directory != null && !applyDirectory(refresh, directory, baseline)) return@coroutineScope
            refreshExecution(refresh, initialRead, openingBasis)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            reportComposerSyncFailure(error)
        } finally {
            composerLock.unlock()
            val currentRuntime = (target as? ConversationTarget.New)?.runtimeId
            if (currentRuntime != null && currentRuntime != openingRuntime) scope.launch { pollComposer() }
        }
    }

    private suspend fun applyDirectory(
        refresh: ComposerRefresh,
        incoming: ComposerInputState,
        baseline: ULong,
    ): Boolean {
        val owner = refresh.owner
        val context = refresh.context
        val request = refresh.request
        var directory = incoming
        check(directory.ownerId == owner) { L10n.text("执行端身份已改变，请重新打开会话，输入已保留") }
        if (awaitingQueueWithdrawal) acceptQueueWithdrawal(directory, owner, context)
        val created = directory.creationFor(draft.input?.id, after = baseline)
        if (target is ConversationTarget.New && created != null) {
            composerLoaded = false
            creation.follow(created)
            return false
        }
        if (draft.input != null && directory.bindings.none { it.context == context }) {
            val ensure = ComposerInputOperation.Ensure(context, UUID.randomUUID().toString(), ComposerInputContent("", emptyList()))
            directory = conversation.io(NativeOperation.CONVERSATION_WRITE) {
                it.manageComposerInputs(ensure)
            }.state ?: error(L10n.text("设备没有返回输入目录"))
            if (request != composerTargetRequest()) return false
        }
        hub.drafts.updateOtherDrafts(peer, composerKey, directory)
        composerRevision = directory.revision
        val version = directory.draftFor(context)
        when (val observation = draft.observe(version, transfersText, (target as? ConversationTarget.New)?.draftId != null, content())) {
            DraftObservation.KeepLocal -> Unit
            is DraftObservation.Replace -> {
                val visible = observation.content
                state.updateComposer { it.copy(draft = visible.text, attachments = visible.attachments) }
                cacheComposer()
            }
        }
        val drafts = composerDraftsForContext(directory.drafts, context, draft.input?.id)
        state.updateComposer { it.copy(drafts = drafts,
            followsCodex = !draft.pending && directory.drafts.any { entry -> entry.inputId == draft.input?.id && entry.source == ComposerDraftSource.CODEX }) }
        for (pending in pendingImports) {
            if ((!pending.uploaded || directory.inputs.any { it.id == pending.inputId }) &&
                (pending.content.text.isNotEmpty() || pending.content.attachments.isNotEmpty())) {
                val saved = checkNotNull(conversation.io(NativeOperation.COMPOSER_SAVE, "retain:${pending.inputId}") {
                    it.manageComposerInputs(ComposerInputOperation.RetainDraft(context, pending.inputId, pending.content, pending.outcomeUnknown))
                }.state)
                directory = saved
                state.updateComposer { it.copy(drafts = composerDraftsForContext(saved.drafts, context, draft.input?.id)) }
            }
            pendingImports = pendingImports - pending
            cacheComposer()
        }
        val recordedTarget = directory.targetFor(context)
        if (recordedTarget != null) observeTarget(recordedTarget) else selection.observeMissing()
        return true
    }

    private suspend fun refreshExecution(
        refresh: ComposerRefresh,
        initialRead: SnapshotResult?,
        openingBasis: OpeningBasis?,
    ) {
        val owner = refresh.owner
        val request = refresh.request
        val context = refresh.context
        hub.stageEditedTarget(peer, composerConversationId(), owner)?.let {
            selection.stageEdited(it.choices, it.expectedRevision)
            cacheComposer()
        }
        val openingComposer = !composerLoaded
        composerLoaded = true
        if (state.value.composer.waitingForHistory) state.updateComposer { it.copy(waitingForHistory = false) }
        val choices = choicesForExecution()
        val currentSnapshot = snapshot
        val observedBasis = refresh.deliveredBasis(initialRead, currentSnapshot, choices)
        val prepared = when {
            observedBasis != null -> observedBasis
            openingBasis != null && request == openingBasis.request -> openingBasis.result.await().getOrThrow()
            else -> conversation.observe { it.readComposerTargetBasis(request, choices) }
        }
        if (openingComposer) {
            logLoad(if (observedBasis != null) "composer_basis_delivered" else "composer_basis_received")
        }
        if (request != composerTargetRequest() || choices != choicesForExecution()) return
        check(prepared.ownerId == owner && prepared.context == context) { L10n.text("执行端身份已改变，请重新打开会话，输入已保留") }
        if (snapshot === currentSnapshot) prepared.historyInput?.let { input ->
            state.update {
                it.copy(
                    controls = it.controls.copy(
                        canSend = input.actions.canSend,
                        inputAccess = input.actions.inputAccess,
                        controlHandoff = input.controlHandoff,
                    ),
                    execution = it.execution.copy(canSwitch = input.actions.canSwitch),
                )
            }
        }
        selection.acceptBasis(prepared)
        if (openingComposer) logLoad("composer_open_input_restored")
        state.updateComposer { it.copy(failure = null, disconnected = false, accessBlock = null) }
        val resolved = publishComposerChoices(owner)
        if (openingComposer) {
            logLoad(if (state.value.readyForNewTurn) "composer_open_prepared" else "composer_open_needs_configuration")
        }
        if (resolved != null && catalog.observation(catalogTarget(resolved.runtimeId)) == null &&
            catalog.failure(catalogTarget(resolved.runtimeId)) == null &&
            (!resolved.effortReady || resolved.hasCurrent && resolved.model == null || needsNativeCatalog(resolved))) {
            loadComposerCatalog()
        }
        // Saving restored edits may wait on a device write. Delivery flushes them under
        // the same lock, so the picker can already use the validated basis.
        saveComposer()
    }
    // Known effort levels alone do not prove a saved native model still exists.
    private fun needsNativeCatalog(next: NextTurn) = target is ConversationTarget.New &&
        next.choice.model is ModelSelection.Native && catalogFor(next.runtimeId) == null && selection.basis?.input?.catalog == null

    private fun publishComposerChoices(owner: String): NextTurn? {
        val runtime = selectedRuntimeId()
        val plan = executionPlan(owner, runtime)
        val resolved = plan?.next
        val catalogTarget = catalogTarget(runtime)
        val chosenModelUnavailable = resolved?.chosenModelUnavailable == true
        val catalogFailure = when {
            resolved?.chosenPermissionUnavailable == true -> L10n.text("所选权限模式不可用，请重新选择")
            chosenModelUnavailable -> resolved.unavailableModelMessage()
            resolved?.chosenEffortUnavailable == true -> L10n.text("所选推理强度不可用，请重新选择。")
            else -> null
        }
        state.update {
            it.copy(
                execution = it.execution.copy(
                    selectedRuntimeId = runtime,
                    nextTurn = resolved,
                    explicitTurnChoice = (plan?.choices ?: choicesForExecution()).turnChoice(runtime, owner),
                    firstTurnChoices = plan?.choices?.takeIf { target is ConversationTarget.New },
                    providers = selection.basis?.input?.providers.orEmpty(),
                    catalogModels = if (resolved == null) catalog.models(catalogTarget).orEmpty() else emptyList(),
                    loadingModelCatalog = catalog.loading(catalogTarget),
                    modelCatalogFailure = catalog.failure(catalogTarget) ?: catalogFailure,
                    modelObservation = catalog.observation(catalogTarget),
                    modelCatalogNote = catalog.staleNote(catalogTarget),
                ),
                composer = it.composer.copy(ready = resolved?.canStart == true &&
                    it.composer.failure == null && !it.composer.disconnected && it.composer.accessBlock == null),
            )
        }
        return resolved
    }

    fun loadComposerCatalog() = readComposerCatalog(RuntimeModelReadMode.AUTOMATIC)

    private fun readComposerCatalog(mode: RuntimeModelReadMode) {
        val request = catalogTarget(selectedRuntimeId())
        catalog.load(request, currentRequest = { catalogTarget(selectedRuntimeId()) }, mode = mode) { showCatalog(request) }
    }

    fun reopen() {
        if (composerCacheBlocked || draft.pending) return
        val saved = runCatching { hub.drafts.read(composerKey) }.getOrNull() ?: return
        val latest = draft.reopen(saved.draft) ?: return
        state.updateComposer { it.copy(draft = latest.text, attachments = latest.attachments) }
    }

    /** Only the visible conversation needs a live model picker. */
    suspend fun followModels() {
        hub.requests.dataChanges(peer, DataTopic.RUNTIME_MODELS).collect { modelsChanged() }
    }

    private fun modelsChanged() {
        val request = catalogTarget(selectedRuntimeId())
        catalog.refresh(currentRequest = { catalogTarget(selectedRuntimeId()) }) { showCatalog(request) }
    }

    private fun showCatalog(request: ComposerCatalogTarget) {
        val owner = composerOwner
        if (owner != null && state.value.execution.nextTurn != null) {
            publishComposerChoices(owner)
        } else {
            state.updateExecution { it.showing(catalog, request) }
        }
    }

    fun retryExecutionSettings() {
        if (state.value.execution.nextTurn == null || !state.value.composer.ready) scope.launch { pollComposer() }
        readComposerCatalog(RuntimeModelReadMode.REFRESH)
    }

    fun stageForDelivery(id: String): ComposerInputContent? {
        if (creation.pending != null) return null
        val source = draft.input ?: return null
        val owner = composerOwner ?: return null
        return draft.stageForDelivery(content())?.also {
            submissionChecks.begin(ComposerSubmissionRegistration(id, targetContext(owner), source.id, source.revision, it))
        }
    }

    suspend fun prepareDelivery(id: String, original: ComposerInputContent): ComposerInput = draft.registering(::content) {
        composerLock.withLock {
            saveComposer()
            val source = checkNotNull(draft.input) { L10n.text("输入来源尚未恢复") }
            val owner = checkNotNull(composerOwner)
            val registration = ComposerSubmissionRegistration(id, targetContext(owner), source.id, source.revision, original)
            submissionChecks.record(registration)
            cacheComposer()
            hub.drafts.awaitSaved()
            val update = conversation.io(NativeOperation.CONVERSATION_WRITE) {
                it.manageComposerInputs(ComposerInputOperation.RegisterSubmission(registration))
            }
            val saved = checkNotNull(update.state?.inputs?.firstOrNull { it.id == source.id })
            draft.adopt(saved, draft.bindingRevision, content())
            draft.endDelivery()
            cacheComposer()
            source
        }
    }

    fun reportDeliveryFailure(error: Exception) {
        if (error.isPermissionUnavailable()) reportComposerSyncFailure(error)
    }

    suspend fun beginHistoryDelivery(id: String) {
        submissionChecks.beginHistory(id)
        cacheComposer()
        hub.drafts.awaitSaved()
    }

    fun completeSubmissionAttempt(id: String) = submissionChecks.finish(id)

    suspend fun querySubmission(id: String): ComposerSubmissionReceipt? {
        val update = submissionChecks.query(id) ?: return null
        val directory = update.state
        val context = composerOwner?.let(::targetContext)
        if (context != null && directory != null && directory.revision >= (composerRevision ?: 0uL)) {
            draft.acceptReceipt(directory.draftFor(context))?.let { saved ->
                state.updateComposer { it.copy(draft = saved.text, attachments = saved.attachments) }
            }
            state.updateComposer { it.copy(drafts = composerDraftsForContext(directory.drafts, context, draft.input?.id)) }
        }
        cacheComposer()
        return update.submission
    }
}
