package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.EditPlacement
import kotlinx.coroutines.CancellationException

internal sealed interface HistoryAttachmentStatus {
    data object Loading : HistoryAttachmentStatus
    data class Ready(val content: HistoryEditAttachmentContent) : HistoryAttachmentStatus
    data object Unavailable : HistoryAttachmentStatus

    fun label(original: Boolean): String? = when (this) {
        Loading -> L10n.text("读取中")
        is Ready -> null
        Unavailable -> if (original) L10n.text("原文件不可用") else L10n.text("文件不可用")
    }
}

private data class HistoryAttachment(
    val id: String,
    val name: String,
    val original: Boolean,
    val read: suspend () -> HistoryEditAttachmentContent,
    val status: HistoryAttachmentStatus = HistoryAttachmentStatus.Loading,
)

internal data class HistoryEditConfirmation(
    val placement: EditPlacement,
    val revision: String?,
    val button: String,
    val consequence: String?,
    val attachmentIssue: String?,
    val canSend: Boolean,
)

internal fun historyEditConfirmation(
    review: HistoryEditReview?,
    chosen: EditPlacement?,
    running: Boolean,
    text: String,
    attachments: List<HistoryAttachmentStatus>,
): HistoryEditConfirmation {
    val placement = if (review?.canReplace == true && chosen != EditPlacement.FORK) EditPlacement.IN_PLACE else EditPlacement.FORK
    val inPlace = placement == EditPlacement.IN_PLACE
    val attachmentIssue = when {
        HistoryAttachmentStatus.Unavailable in attachments -> L10n.text("请重新读取或移除不可用的附件")
        HistoryAttachmentStatus.Loading in attachments -> L10n.text("附件读取完成后即可发送")
        else -> null
    }
    val consequence = when {
        review?.revision == null -> null
        inPlace -> {
            val following = review.editable?.followingTurns
            val scope = if (following == null) L10n.text("这条消息及之后的内容") else L10n.text("这条消息及之后的 {value} 轮", following)
            if (running) L10n.text("将先停止当前回复，再替换{value}", scope) else L10n.text("替换{value}", scope)
        }
        !review.canReplace -> L10n.text("{value}，将新建会话", review.inPlaceReason?.let(L10n::diagnostic) ?: L10n.text("此会话不支持原地替换"))
        else -> L10n.text("以这条消息之前的内容新建会话，原会话不变")
    }
    return HistoryEditConfirmation(
        placement, review?.revision, if (inPlace) L10n.text("替换并发送") else L10n.text("新建并发送"), consequence, attachmentIssue,
        review?.revision != null && attachmentIssue == null && (text.isNotBlank() || attachments.isNotEmpty()),
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EditMessageSheet(
    selected: DeliveredMessage,
    header: ConversationHeader,
    listing: DeviceListing,
    running: Boolean,
    actions: HistoryEditActions,
    dismiss: () -> Unit,
    copied: () -> Unit,
    applied: (String?) -> Unit,
) {
    val field = remember {
        val originalText = selected.editableText()
        TextFieldState(originalText, TextRange(originalText.length))
    }
    val text = field.text.toString()
    var source by remember { mutableStateOf<HistoryEditReview?>(null) }
    var review by remember { mutableStateOf<HistoryEditReview?>(null) }
    var reviewing by remember { mutableStateOf(true) }
    var historyChanged by remember { mutableStateOf(false) }
    var reviewFailure by remember { mutableStateOf<String?>(null) }
    var reviewAttempt by remember { mutableIntStateOf(0) }
    var placement by remember { mutableStateOf<EditPlacement?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    var unconfirmed by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }

    var attachments by remember { mutableStateOf(emptyList<HistoryAttachment>()) }
    var nextFileId by remember { mutableIntStateOf(0) }
    fun updateAttachment(id: String, status: HistoryAttachmentStatus) {
        attachments = attachments.map { item ->
            if (item.id == id) item.copy(
                name = (status as? HistoryAttachmentStatus.Ready)?.content?.name ?: item.name,
                status = status,
            ) else item
        }
    }

    LaunchedEffect(reviewAttempt) {
        try {
            val result = actions.review(selected.id, historyChanged)
            review = result
            val message = result.message
            if (source == null && result.revision != null && message != null) {
                source = result
                field.setTextAndPlaceCursorAtEnd(message.editableText())
                attachments = message.blocks.mapIndexedNotNull { index, block ->
                    if (block !is DeliveredBlock.File && block !is DeliveredBlock.Image) return@mapIndexedNotNull null
                    HistoryAttachment("original:$index", attachmentDisplayName(index, block), original = true, read = {
                        actions.readAttachment(result, index)
                    })
                }
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            reviewFailure = error.describe()
        } finally {
            reviewing = false
        }
    }
    for (attachment in attachments) key(attachment.id) {
        if (attachment.status == HistoryAttachmentStatus.Loading) LaunchedEffect(Unit) {
            val status = try {
                HistoryAttachmentStatus.Ready(attachment.read())
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                HistoryAttachmentStatus.Unavailable
            }
            updateAttachment(attachment.id, status)
        }
    }

    val sourceReview = source
    val original = sourceReview?.original
    var runtimeChoice by remember { mutableStateOf<String?>(null) }
    val runtime = runtimeChoice ?: original?.runtimeId ?: sourceReview?.sourceRuntime
    val choices = remember { mutableStateMapOf<String, TurnChoice>() }
    val recorded = original?.takeIf { it.runtimeId == runtime }
    val choice = runtime?.let(choices::get) ?: TurnChoice()
    var options by remember { mutableStateOf<HistoryEditOptions?>(null) }
    var optionsFailure by remember { mutableStateOf<String?>(null) }
    var optionsAttempt by remember { mutableIntStateOf(0) }
    var settingsOpen by remember { mutableStateOf(false) }
    val loaded = options?.takeIf { it.input.runtimeId == runtime }
    val next = remember(loaded, choice) { loaded?.resolve(choice) }
    val configIssue = when {
        optionsFailure != null -> optionsFailure
        next?.chosenModelUnavailable == true -> next.unavailableModelMessage()
        next?.chosenEffortUnavailable == true -> L10n.text("所选推理强度不可用，请重新选择。")
        next?.chosenPermissionUnavailable == true ->
            L10n.text("所选权限模式不可用，请重新选择")
        else -> null
    }
    LaunchedEffect(runtime, optionsAttempt) {
        if (runtime == null) return@LaunchedEffect
        optionsFailure = null
        try {
            val basis = loaded ?: actions.executionOptions(runtime, original)
            options = basis
            try {
                options = actions.refreshCatalog(basis, if (optionsAttempt == 0) app.velune.bindings.application.RuntimeModelReadMode.AUTOMATIC else app.velune.bindings.application.RuntimeModelReadMode.REFRESH)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                // A missing catalog is an unknown observation, not a rejected choice.
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            optionsFailure = error.describe()
        }
        actions.catalogChanges.collect {
            val current = options?.takeIf { it.input.runtimeId == runtime } ?: return@collect
            options = actions.refreshCatalog(current, app.velune.bindings.application.RuntimeModelReadMode.OBSERVE)
        }
    }

    val editorScroll = rememberScrollState()
    val locked = busy || header.connectionInterrupted
    val canDismiss = !busy
    val canHide = rememberUpdatedState {
        if (settingsOpen) {
            settingsOpen = false
            false
        } else canDismiss
    }
    val confirmation = historyEditConfirmation(review, placement, running, text, attachments.map { it.status })
    val copy = rememberCopy()
    val copyAndClose = rememberCopy(onCopied = copied)
    val close = { if (canDismiss) dismiss() }
    val unavailable = !reviewing && reviewFailure == null && review?.revision == null
    val canConfigure = sourceReview != null && !unavailable && !unconfirmed
    val notice = reviewFailure?.let {
        if (historyChanged) L10n.text("重新读取会话失败：{value}", it) else L10n.text("无法读取编辑资格：{value}", it)
    } ?: when {
        unavailable -> review?.unavailableReason?.let(L10n::diagnostic)
            ?: L10n.text("暂时无法确认原消息的编辑状态；编辑副本仍保留。")
        reviewing && historyChanged -> L10n.text("会话在你编辑期间有更新，正在重新读取…")
        reviewing -> L10n.text("正在读取会话…")
        historyChanged -> L10n.text("会话在你编辑期间有更新，已按最新内容重新计算")
        else -> null
    }

    ModalBottomSheet(sheetState = rememberModalBottomSheetState(
        skipPartiallyExpanded = true,
        confirmValueChange = remember { { value -> value != SheetValue.Hidden || canHide.value() } },
    ), onDismissRequest = close) {
        val openAfterKeyboard = rememberOpenAfterKeyboardDismissal()
        val focus = LocalFocusManager.current
        if (settingsOpen && runtime != null) {
            ConversationExecutionSettingsContent(
                ExecutionSettingsStep.OVERVIEW, null, header,
                ExecutionSettingsState.forMessage(
                    runtime = runtime,
                    choice = choice,
                    next = next,
                    locked = locked,
                    loading = loaded == null && optionsFailure == null,
                    catalogFailure = configIssue ?: loaded?.catalogReadFailure,
                    observation = loaded?.observation,
                    providers = loaded?.input?.providers.orEmpty(),
                ),
                listing,
                ExecutionSettingsChoices.forMessage(
                    choice = choice,
                    selectRuntime = { runtimeChoice = it },
                    update = { choices[runtime] = it },
                    retry = { optionsAttempt++ },
                ),
                dismiss = { settingsOpen = false },
                returnToEditor = true,
                original = original,
            )
        } else {
            Column(Modifier.imePadding().navigationBarsPadding().padding(horizontal = 16.dp)) {
                MessageEditHeader(L10n.text("编辑消息"), canDismiss, close) {
                    if (unavailable || unconfirmed) {
                        CopyIconButton(MaterialTheme.typography.titleMedium, L10n.text("复制内容"), enabled = text.isNotBlank()) {
                            if (unavailable) copyAndClose(text) else copy(text)
                        }
                    }
                }
                notice?.let {
                    Box(Modifier.padding(bottom = 8.dp)) {
                        if (historyChanged && reviewFailure == null) HistoryChangeNotice(it)
                        else EditNotice(it, error = reviewFailure != null || unavailable)
                    }
                }
                Column(
                    Modifier.weight(1f, fill = false).verticalScroll(editorScroll).padding(bottom = 8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    header.connection.summary?.let { EditNotice(it) }
                    if (reviewing) LinearProgressIndicator(Modifier.fillMaxWidth())
                    if (reviewFailure != null) TextButton(onClick = {
                        reviewing = true
                        reviewFailure = null
                        reviewAttempt++
                    }) { Text(L10n.text("重试读取")) }
                    MessageEditInput(field, readOnly = busy || !canConfigure)
                    if (canConfigure) {
                        MessageEditExecution(next.executionSummary(recorded), runtime?.let(listing.harnessLabels::get), !locked) {
                            openAfterKeyboard { settingsOpen = true }
                        }
                        if (configIssue != null) EditNotice(configIssue, error = true)
                        else if (next == null) EditNotice(L10n.text("正在读取执行配置…"))
                        if (optionsFailure != null) TextButton(onClick = { optionsAttempt++ }) { Text(L10n.text("重新读取执行配置")) }
                        MessageEditAttachments(
                            attachments.map { attachment ->
                                ComposerFileChip(
                                    attachment.id, attachment.name, attachment.status.label(attachment.original),
                                    loading = attachment.status == HistoryAttachmentStatus.Loading,
                                    unavailable = attachment.status == HistoryAttachmentStatus.Unavailable,
                                    retry = if (attachment.status == HistoryAttachmentStatus.Unavailable) {
                                        { updateAttachment(attachment.id, HistoryAttachmentStatus.Loading) }
                                    } else null,
                                )
                            },
                            enabled = !busy,
                            remove = { id -> attachments = attachments.filterNot { it.id == id } },
                        ) { readers ->
                            attachments = attachments + readers.map { read ->
                                HistoryAttachment("new:${nextFileId++}", L10n.text("新附件"), original = false, read = {
                                    val file = read()
                                    HistoryEditAttachmentContent(file.name, file.requireContent())
                                })
                            }
                        }
                        confirmation.attachmentIssue?.let { EditNotice(it, error = true) }
                        MessageEditPlacement(
                            placement = confirmation.placement,
                            canReplace = review?.canReplace == true,
                            enabled = !busy && !reviewing && review?.revision != null,
                            onSelect = { placement = it },
                        )
                        confirmation.consequence?.let { EditNotice(it) }
                    }
                    failure?.let { EditNotice(it, error = true) }
                    if (canConfigure) Button(
                        modifier = Modifier.fillMaxWidth(),
                        enabled = confirmation.canSend && !reviewing && reviewFailure == null && !locked &&
                            next?.canStart == true && loaded != null && configIssue == null,
                        onClick = {
                            val revision = confirmation.revision ?: return@Button
                            val owner = loaded?.owner ?: return@Button
                            val execution = next ?: return@Button
                            focus.clearFocus()
                            failure = null
                            busy = true
                            actions.submit(
                                HistoryEditSubmission(selected.id, text.trim(), confirmation.placement, revision,
                                    HistoryEditExecution(owner, execution),
                                    attachments.map { (it.status as HistoryAttachmentStatus.Ready).content }),
                            ) { result ->
                                busy = false
                                when (result) {
                                    is HistoryEditResult.Applied -> applied(result.replacementId)
                                    HistoryEditResult.HistoryChanged -> {
                                        historyChanged = true
                                        reviewing = true
                                        reviewAttempt++
                                    }
                                    HistoryEditResult.Unconfirmed -> {
                                        unconfirmed = true
                                        failure = L10n.text("发送结果待确认，请在会话中核对")
                                    }
                                    is HistoryEditResult.Failed -> failure = result.detail
                                }
                            }
                        },
                    ) {
                        if (busy) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        else Text(confirmation.button)
                    }
                }
            }
        }
    }
}

@Composable
private fun HistoryChangeNotice(text: String) {
    Surface(
        Modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite },
        color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        shape = MaterialTheme.shapes.small,
    ) {
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(Icons.Outlined.Info, contentDescription = null, modifier = Modifier.size(18.dp))
            Text(text, style = MaterialTheme.typography.bodySmall)
        }
    }
}

@Composable
private fun EditNotice(text: String, error: Boolean = false) {
    Text(
        text,
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        style = MaterialTheme.typography.bodySmall,
        color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
