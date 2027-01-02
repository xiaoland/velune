package app.velune.android

import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ComposedTurn
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.NewConversationChoice
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.application.resolveObservedNextTurn
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.runtimeModelEntry
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.QueuedMessageEditContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

private enum class QueueExit { RETURN_TO_LIST, CLOSE_SHEET }

private data class QueueMenuReview(
    val message: QueuedMessage,
    val options: List<QueueMenuOption>,
    val order: List<String>,
)

internal class QueuedEditDraft(val message: QueuedMessage) {
    val original = requireNotNull(message.editContext)
    val initialChoice = TurnChoice(original.selection, original.effort, original.permissionMode)
    val input = TextFieldState(message.text, TextRange(message.text.length))
    val retained = mutableStateOf(message.attachments.indices.toList())
    val added = mutableStateOf(emptyList<ComposerAttachment>())
    val runtime = mutableStateOf(original.runtimeId)
    val choices = mutableStateMapOf(original.runtimeId to initialChoice)
    val uploading = mutableStateOf(false)
    var settingsOpen by mutableStateOf(false)

    val hasChanges: Boolean get() = input.text.toString() != message.text || retained.value.size != message.attachments.size ||
        added.value.isNotEmpty() || uploading.value || runtime.value != original.runtimeId ||
        choices[original.runtimeId] != initialChoice
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ConversationQueueSheet(
    state: ConversationState,
    header: ConversationHeader,
    listing: DeviceListing,
    actions: QueueActions,
    dismiss: () -> Unit,
) {
    var editing by remember { mutableStateOf<QueuedEditDraft?>(null) }
    var deleting by remember { mutableStateOf<QueuedMessage?>(null) }
    var discard by remember { mutableStateOf<QueueExit?>(null) }
    var queueActionNotice by remember { mutableStateOf<String?>(null) }
    val editorBusy = editing?.let { it.message.id in state.queue.changesInProgress } == true
    fun canLeave(target: QueueExit): Boolean {
        if (editorBusy) return false
        if (editing?.hasChanges != true) return true
        discard = target
        return false
    }
    val back = { if (canLeave(QueueExit.RETURN_TO_LIST)) editing = null }
    val select: (QueuedMessage, QueueAction, List<String>) -> Unit = { message, action, reviewedOrder ->
        queueActionNotice = null
        val submit = {
            val operation = action.commandFor(message)
            if (operation != null) actions.submit(message.id, operation) {}
            else queueActionNotice = L10n.text("此操作当前不可用")
        }
        when (action) {
            QueueAction.EDIT -> editing = QueuedEditDraft(message)
            QueueAction.REMOVE -> deleting = message
            QueueAction.MOVE_FIRST -> {
                if (state.queue.messages.map { it.id } == reviewedOrder) submit()
                else queueActionNotice = queueOrderChangedNotice
            }
            else -> submit()
        }
    }
    val queueList = rememberLazyListState()
    val canHide = rememberUpdatedState {
        val editor = editing
        if (editor != null && editor.settingsOpen) {
            editor.settingsOpen = false
            false
        } else canLeave(QueueExit.CLOSE_SHEET)
    }
    ModalBottomSheet(sheetState = rememberModalBottomSheetState(
        skipPartiallyExpanded = true,
        confirmValueChange = remember { { value -> value != SheetValue.Hidden || canHide.value() } },
    ), onDismissRequest = dismiss) {
        SheetBackHandler(enabled = editing != null, onBack = back)
        val selected = editing
        if (selected != null) {
            QueuedMessageEditor(
                selected, header, listing, state.queue.preparation?.queuedMessageId == selected.message.id,
                editorBusy, actions, cancel = back, saved = { editing = null },
            )
        } else {
            Text(L10n.text("排队消息（{value}）", state.queue.messages.size), style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp))
            val status = queueActionNotice ?: state.queue.notice ?: header.connection.summary ?: state.queueRecoveryMessage ?: state.queueProgress
                ?: L10n.text("当前回复结束后依次发送").takeUnless { state.queue.messages.any { it.pendingSteer } }
            status?.let { QueueStatusText(it, Modifier.padding(start = 24.dp, end = 24.dp, bottom = 8.dp)) }
            val differing = state.queue.messages.mapNotNull { it.editContext }.filter(state::queuedExecutionDiffers)
            val runtimes = differing.filter { context ->
                state.execution.selectedRuntimeId != context.runtimeId ||
                    runtimeModelEntry(context.selection, state.execution.nextTurn?.models.orEmpty()) == null
            }.map { it.runtimeId }.distinct()
            val loadOptions by rememberUpdatedState(actions.executionOptions)
            val catalogs by produceState(emptyMap<String, List<RuntimeModel>>(), runtimes, state.conversation?.id) {
                var observations = emptyMap<String, HistoryEditOptions>()
                suspend fun read(mode: RuntimeModelReadMode) {
                    val previous = observations
                    observations = coroutineScope {
                        runtimes.map { runtime ->
                            async {
                                val options = try {
                                    previous[runtime]?.let { actions.refreshCatalog(it, mode) } ?: loadOptions(runtime)
                                } catch (error: CancellationException) {
                                    throw error
                                } catch (_: Exception) {
                                    previous[runtime]
                                }
                                options?.let { runtime to it }
                            }
                        }.mapNotNull { it.await() }.toMap()
                    }
                    value = observations.mapValues { it.value.observation?.lastGood?.models.orEmpty() }
                }
                read(RuntimeModelReadMode.AUTOMATIC)
                actions.catalogChanges.collect { read(RuntimeModelReadMode.OBSERVE) }
            }
            val queue = state.queue
            val messageOrder = queue.messages.map { it.id }
            var activeOrderHandle by remember { mutableStateOf<HandleOrder?>(null) }
            val order = rememberHandleOrder(
                messageOrder, if (state.controls.externalController == null) queue.reorderable else IntRange.EMPTY,
                enabled = !header.connectionInterrupted && queue.changesInProgress.isEmpty(),
            ) { from, to, reviewedOrder ->
                if (messageOrder != reviewedOrder) {
                    queueActionNotice = queueOrderChangedNotice
                } else {
                    val operation = queue.move(from, to)
                    if (operation != null) actions.submit(queue.messages[from].id, operation) {}
                    else queueActionNotice = L10n.text("这条排队消息已变化，请核对最新队列。")
                }
            }
            LaunchedEffect(messageOrder) {
                if (activeOrderHandle?.draggingIndex != null) queueActionNotice = queueOrderChangedNotice
                activeOrderHandle = order
            }
            LazyColumn(Modifier.navigationBarsPadding().padding(bottom = 16.dp), state = queueList) {
                if (state.queue.messages.isEmpty()) item { ListItem(headlineContent = { Text(L10n.text("没有排队消息")) }) }
                itemsIndexed(state.queue.messages, key = { _, message -> message.id }) { index, message ->
                    QueueRow(
                        message, queueOptions(state, message, index),
                        ownerWaiting = state.controls.externalController?.let { L10n.text("等待 {value} 执行", L10n.text(it.name)) },
                        executionModel = message.editContext?.takeIf(state::queuedExecutionDiffers)?.let { context ->
                            val models = catalogs[context.runtimeId].orEmpty().ifEmpty {
                                state.execution.nextTurn?.takeIf { it.runtimeId == context.runtimeId }?.models.orEmpty()
                            }
                            context.displayModel(models)
                        },
                        agent = message.editContext?.runtimeId?.let(listing.harnessLabels::get),
                        busy = message.id in state.queue.changesInProgress,
                        connected = !header.connectionInterrupted,
                        modifier = Modifier.animateItem().then(order.row(index)),
                        handle = { order.Grip(index, message.firstLine().take(60)) },
                        messageOrder = messageOrder,
                        onAction = select,
                    )
                }
            }
        }
    }
    discard?.let { target ->
        AlertDialog(
            onDismissRequest = { discard = null },
            title = { Text(L10n.text("放弃对排队消息的修改？")) },
            text = { Text(L10n.text("离开后将无法取回这里未保存的修改。")) },
            confirmButton = {
                TextButton(enabled = !editorBusy, onClick = {
                    discard = null
                    if (target == QueueExit.CLOSE_SHEET) dismiss() else editing = null
                }) { Text(L10n.text("放弃修改"), color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { discard = null }) { Text(L10n.text("继续编辑")) } },
        )
    }
    deleting?.let { message ->
        val contentChanged = !state.canConfirmQueueRemoval(message)
        val busy = message.id in state.queue.changesInProgress
        val canRemove = !contentChanged && !busy
        AlertDialog(
            onDismissRequest = { deleting = null },
            title = { Text(L10n.text("删除这条排队消息？")) },
            text = {
                Column {
                    Text(message.firstLine(), maxLines = 3, overflow = TextOverflow.Ellipsis)
                    if (contentChanged) QueueStatusText(queueRemovalChangedNotice)
                    else if (busy) QueueStatusText(L10n.text("正在更新排队消息…"))
                    else header.connection.summary?.let { QueueStatusText(it) }
                }
            },
            confirmButton = {
                TextButton(
                    enabled = canRemove && !header.connectionInterrupted,
                    onClick = {
                        deleting = null
                        val operation = QueueAction.REMOVE.commandFor(message)
                        if (operation != null) actions.submit(message.id, operation) {}
                        else queueActionNotice = L10n.text("此操作当前不可用")
                    },
                ) { Text(L10n.text("删除"), color = if (canRemove && !header.connectionInterrupted) MaterialTheme.colorScheme.error else Color.Unspecified) }
            },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text(L10n.text("取消")) } },
        )
    }
}

@Composable
internal fun QueueStatusText(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier.semantics { liveRegion = LiveRegionMode.Polite },
        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

private fun QueuedMessage.firstLine() = text.lineSequence().firstOrNull { it.isNotBlank() }?.trim()
    ?: attachments.firstOrNull()?.let(::lastPathComponent) ?: L10n.text("排队消息")

private fun QueuedMessageEditContext.displayModel(models: List<RuntimeModel>): String =
    (if (selection == null) models.firstOrNull { it.isDefault } else runtimeModelEntry(selection, models))
        ?.name?.let(::compactModelName)
        ?: when (val model = selection) {
            is ModelSelection.Native -> compactModelName(model.modelId)
            is ModelSelection.Managed -> L10n.text("托管模型")
            null -> L10n.text("自动")
        }

@Composable
private fun QueueRow(
    message: QueuedMessage,
    options: List<QueueMenuOption>,
    ownerWaiting: String?,
    executionModel: String?,
    agent: HarnessLabel?,
    busy: Boolean,
    connected: Boolean,
    modifier: Modifier,
    handle: @Composable () -> Unit,
    messageOrder: List<String>,
    onAction: (QueuedMessage, QueueAction, List<String>) -> Unit,
) {
    var selected by remember(message.editContext?.revision) { mutableStateOf<QueueMenuReview?>(null) }
    val haptics = LocalHapticFeedback.current
    val canOpen = !busy && connected && options.isNotEmpty()
    LaunchedEffect(canOpen) { if (!canOpen) selected = null }
    val files = message.attachments
    Row(
        modifier = modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp).semantics(mergeDescendants = true) {
            customActions = if (!canOpen) emptyList() else options.mapNotNull { option ->
                if (option.disabledReason != null) null
                else CustomAccessibilityAction(option.action.label) { onAction(message, option.action, messageOrder); true }
            }
        },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val menu = Modifier.pointerInput(canOpen, message, haptics) {
            if (canOpen) detectTapGestures(onLongPress = {
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                selected = QueueMenuReview(message, options, messageOrder)
            })
        }
        Column(
            modifier = Modifier.weight(1f).then(menu).padding(end = 8.dp, top = 12.dp, bottom = 12.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                message.text.ifBlank { if (files.isEmpty()) L10n.text("排队消息") else L10n.text("附件") },
                style = MaterialTheme.typography.bodyLarge,
                maxLines = 3, overflow = TextOverflow.Ellipsis,
            )
            val secondary = MaterialTheme.colorScheme.onSurfaceVariant
            if (ownerWaiting != null) QueueStatusText(ownerWaiting)
            if (message.pendingSteer) {
                QueueStatusText(L10n.text("等待工具调用结束"))
            }
            if (files.isNotEmpty()) {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Outlined.AttachFile, contentDescription = L10n.text("附件"), tint = secondary, modifier = Modifier.size(16.dp))
                    val first = lastPathComponent(files.first())
                    Text(if (files.size == 1) first else L10n.text("{0} 等 {1} 个文件", first, files.size),
                        style = MaterialTheme.typography.bodyMedium,
                        color = secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            if (executionModel != null) {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                    HarnessBadge(agent, muted = true)
                    Text(executionModel, style = MaterialTheme.typography.labelLarge, color = secondary,
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        handle()
        Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
            if (busy) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
            else if (options.isNotEmpty()) IconButton(enabled = connected, onClick = { selected = QueueMenuReview(message, options, messageOrder) }, modifier = Modifier.size(48.dp)) {
                Icon(Icons.Filled.MoreVert, contentDescription = L10n.text("排队消息操作"))
            }
            val menuReview = selected
            DropdownMenu(expanded = canOpen && menuReview != null, onDismissRequest = { selected = null }) {
                (menuReview?.options ?: options).forEach { option ->
                    if (option.action == QueueAction.REMOVE) HorizontalDivider()
                    DropdownMenuItem(
                        enabled = option.disabledReason == null,
                        text = {
                            Column {
                                Text(
                                    option.action.label,
                                    color = if (option.action == QueueAction.REMOVE && option.disabledReason == null)
                                        MaterialTheme.colorScheme.error else Color.Unspecified,
                                )
                                option.disabledReason?.let {
                                    Text(it, style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        },
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                        onClick = {
                            val reviewed = selected
                            selected = null
                            if (reviewed != null) onAction(reviewed.message, option.action, reviewed.order)
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun QueuedMessageEditor(
    draft: QueuedEditDraft,
    header: ConversationHeader,
    listing: DeviceListing,
    executionLocked: Boolean,
    busy: Boolean,
    actions: QueueActions,
    cancel: () -> Unit,
    saved: () -> Unit,
) {
    val message = draft.message
    val original = draft.original
    val initialChoice = draft.initialChoice
    val field = draft.input
    val text = field.text.toString()
    var retained by draft.retained
    var added by draft.added
    var runtime by draft.runtime
    val choices = draft.choices
    val activeRuntime = if (executionLocked) original.runtimeId else runtime
    val choice = if (executionLocked) initialChoice else choices[activeRuntime] ?: TurnChoice(null, null, null)
    var options by remember { mutableStateOf<HistoryEditOptions?>(null) }
    var configFailure by remember { mutableStateOf<String?>(null) }
    var failure by remember { mutableStateOf<QueueResult?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    var uploading by draft.uploading
    var attachmentFailure by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val openAfterKeyboard = rememberOpenAfterKeyboardDismissal()
    val copy = rememberCopy()
    val loaded = options?.input?.takeIf { it.runtimeId == activeRuntime }
    val next = remember(options, loaded, choice) {
        loaded?.let {
            resolveObservedNextTurn(it.copy(
                kept = choice, runtimeChoices = null, newConversation = NewConversationChoice.Chosen(choice),
            ), options?.planningObservation)
        }
    }
    val agent = listing.harnessLabels[activeRuntime]
    val summary = next?.executionSummary() ?: ExecutionSummary(
        when (val model = choice.model) {
            is ModelSelection.Native -> model.modelId
            is ModelSelection.Managed -> if (loaded == null) L10n.text("模型") else model.modelRecordKey
            null -> L10n.text("自动")
        },
        choice.effort,
    )
    val changedExecution = activeRuntime != original.runtimeId || choice != initialChoice
    val busyOrOffline = busy || header.connectionInterrupted
    val canSave = !busyOrOffline && !uploading && failure !is QueueResult.Conflict && failure != QueueResult.Unconfirmed &&
        (text.isNotBlank() || retained.isNotEmpty() || added.isNotEmpty()) &&
        (!changedExecution || next?.canStart == true)
    LaunchedEffect(activeRuntime, attempt) {
        configFailure = null
        try {
            options = options?.takeIf { it.input.runtimeId == activeRuntime }?.let { actions.refreshCatalog(it, RuntimeModelReadMode.REFRESH) } ?: actions.executionOptions(activeRuntime)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            configFailure = error.describe()
        }
        actions.catalogChanges.collect {
            val current = options?.takeIf { it.input.runtimeId == activeRuntime } ?: return@collect
            options = actions.refreshCatalog(current, RuntimeModelReadMode.OBSERVE)
        }
    }
    val editorScroll = rememberScrollState()
    if (draft.settingsOpen && !executionLocked) {
        ConversationExecutionSettingsContent(
            ExecutionSettingsStep.OVERVIEW, null, header,
            ExecutionSettingsState.forMessage(
                runtime = activeRuntime,
                choice = choice,
                next = next,
                locked = busyOrOffline,
                loading = loaded == null && configFailure == null,
                catalogFailure = configFailure ?: options?.catalogReadFailure,
                observation = options?.observation,
                providers = loaded?.providers.orEmpty(),
            ),
            listing,
            ExecutionSettingsChoices.forMessage(
                choice = choice,
                selectRuntime = { runtime = it },
                update = { choices[activeRuntime] = it },
                retry = { attempt++ },
            ),
            dismiss = { draft.settingsOpen = false },
            returnToEditor = true,
        )
        return
    }
    Column(Modifier.imePadding().navigationBarsPadding().padding(horizontal = 16.dp).padding(bottom = 8.dp)) {
        val copyOnly = failure is QueueResult.Conflict || failure == QueueResult.Unconfirmed
        MessageEditHeader(L10n.text("编辑排队消息"), !busy, cancel) {
            if (copyOnly) CopyIconButton(MaterialTheme.typography.titleMedium, L10n.text("复制内容"), enabled = text.isNotBlank()) {
                copy(text)
            }
        }
        Column(
            Modifier.weight(1f, fill = false).verticalScroll(editorScroll),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            header.connection.summary?.let { QueueStatusText(it) }
            val files = retained.map { ComposerFileChip("original:$it", lastPathComponent(message.attachments[it])) } +
                added.map { ComposerFileChip(it.id, it.name) }
            MessageEditInput(field, readOnly = busy)
            MessageEditExecution(summary, agent, enabled = !busyOrOffline && !executionLocked) {
                openAfterKeyboard { draft.settingsOpen = true }
            }
            if (executionLocked) QueueStatusText(L10n.text("已为此消息准备接续，当前仅可修改正文和附件"))
            if (changedExecution && configFailure != null) QueueStatusText(checkNotNull(configFailure))
            MessageEditAttachments(
                files, enabled = !busy, canAdd = !busyOrOffline, uploading = uploading,
                remove = { id ->
                    val originalIndex = id.removePrefix("original:").toIntOrNull().takeIf { id.startsWith("original:") }
                    if (originalIndex != null) retained = retained.filterNot { it == originalIndex }
                    else added = added.filterNot { it.id == id }
                },
            ) { readers ->
                scope.launch {
                    uploading = true
                    attachmentFailure = null
                    try {
                        for (read in readers) {
                            val file = read()
                            added = added + actions.upload(file.name, file.requireContent())
                        }
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        attachmentFailure = error.describe()
                    } finally {
                        uploading = false
                    }
                }
            }
            attachmentFailure?.let { QueueStatusText(it) }
            val feedback = when (val result = failure) {
                is QueueResult.Conflict -> result.detail
                QueueResult.Unconfirmed -> L10n.text("保存结果待确认，请核对队列")
                is QueueResult.Failed -> result.detail
                else -> null
            }
            feedback?.let { QueueStatusText(it) }
            if (!copyOnly) Button(modifier = Modifier.fillMaxWidth(), enabled = canSave, onClick = {
                failure = null
                actions.submit(message.id, SendQueueOperation.Replace(
                    message.id, original.revision, activeRuntime, choice.model, retained.map(Int::toUInt),
                    ComposedTurn(
                        text = text.trim(),
                        effort = if (changedExecution) next?.deliveryChoice?.effort else choice.effort,
                        attachments = added.turnReferences(),
                        permissionMode = choice.permissionMode,
                    ),
                )) {
                    if (it == QueueResult.Applied) saved() else failure = it
                }
            }) {
                if (busy) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                else Text(L10n.text("保存"))
            }
        }
    }
}
