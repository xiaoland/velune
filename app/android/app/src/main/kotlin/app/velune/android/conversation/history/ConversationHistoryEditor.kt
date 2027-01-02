package app.velune.android

import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerInputOperation
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerRuntimeChoice
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.ComposerTargetRequest
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredImageSource
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.MessagePayload
import java.util.Base64
import app.velune.bindings.conversation.EditPlacement
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.NextTurnInput
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.application.resolveObservedHistoryTurn
import app.velune.bindings.application.retainRuntimeModelObservation
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.RuntimeModelReadMode
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import app.velune.bindings.BindingMessageReference
import app.velune.bindings.BindingException
import app.velune.bindings.EditedMessage
import app.velune.bindings.EditedTarget
import app.velune.bindings.VeluneApplication
import app.velune.bindings.conversation.TurnSettings
import app.velune.bindings.conversation.EditableMessage

data class HistoryEditOptions(
    val owner: String, val input: NextTurnInput, val original: TurnSettings? = null,
    val observation: RuntimeModelCatalog? = null, val catalogReadFailure: String? = null,
) {
    internal val planningObservation: RuntimeModelCatalog?
        get() = if (catalogReadFailure == null) observation else retainRuntimeModelObservation(observation)
    internal fun resolve(choice: TurnChoice): NextTurn = resolveObservedHistoryTurn(input.copy(kept = choice), original, planningObservation)
}

data class HistoryEditExecution(val owner: String, val next: NextTurn)

data class HistoryEditReview(
    val message: DeliveredMessage?,
    val editable: EditableMessage?,
    val unavailableReason: String?,
    val inPlaceReason: String?,
    val sourceRuntime: String,
    val original: TurnSettings?,
) {
    val revision: String? get() = editable?.revision?.takeIf { message != null }
    val canReplace: Boolean get() = revision != null && editable?.inPlace == true
}

data class HistoryEditAttachmentContent(val name: String, val bytes: ByteArray)

data class HistoryEditSubmission(
    val messageId: String,
    val text: String,
    val placement: EditPlacement,
    val revision: String,
    val execution: HistoryEditExecution,
    val attachments: List<HistoryEditAttachmentContent>,
)

sealed interface HistoryEditResult {
    data class Applied(val replacementId: String? = null) : HistoryEditResult
    data object HistoryChanged : HistoryEditResult
    data object Unconfirmed : HistoryEditResult
    data class Failed(val detail: String) : HistoryEditResult
}

class HistoryEditActions(
    val review: suspend (String, Boolean) -> HistoryEditReview = { _, _ -> error(L10n.text("编辑暂不可用")) },
    val executionOptions: suspend (String, TurnSettings?) -> HistoryEditOptions = { _, _ -> error(L10n.text("执行配置暂不可用")) },
    val refreshCatalog: suspend (HistoryEditOptions, RuntimeModelReadMode) -> HistoryEditOptions = { options, _ -> options },
    val catalogChanges: Flow<Unit> = emptyFlow(),
    val readAttachment: suspend (HistoryEditReview, Int) -> HistoryEditAttachmentContent = { _, _ -> error(L10n.text("原文件不可用")) },
    val submit: (HistoryEditSubmission, (HistoryEditResult) -> Unit) -> Unit = { _, done ->
        done(HistoryEditResult.Failed(L10n.text("编辑暂不可用")))
    },
)

internal fun Throwable.historyEditFailureCode(): String? = (this as? BindingException.Diagnostic)?.code

internal class ConversationHistoryEditor(
    private val hub: DeviceHub,
    private val peer: String,
    private val conversationId: () -> String?,
) {
    suspend fun options(current: DeliveredSnapshot, runtime: String, original: TurnSettings?): HistoryEditOptions {
        val request = ComposerTargetRequest(current.conversation.runtimeId, current.conversation.id)
        val observed = observe {
            it.readComposerTargetBasis(request, ComposerTargetChoices(runtime, null, emptyList(), true))
        }
        return HistoryEditOptions(observed.ownerId, observed.input, original)
    }

    suspend fun refreshCatalog(current: DeliveredSnapshot, options: HistoryEditOptions, mode: RuntimeModelReadMode): HistoryEditOptions = try {
        val observation = observe {
            it.runtimeModelObservation(options.input.runtimeId, current.conversation.id, null, null, mode)
        }
        options.copy(observation = observation, catalogReadFailure = null)
    } catch (error: CancellationException) {
        throw error
    } catch (error: Exception) {
        options.copy(catalogReadFailure = error.describe())
    }

    suspend fun edit(
        current: DeliveredSnapshot,
        submission: HistoryEditSubmission,
        submissionId: String,
    ): Pair<EditedMessage, EditedTarget> {
        val (owner, next) = submission.execution
        val placement = submission.placement
        val context = ComposerContextKey.Conversation(owner, current.conversation.id)
        val base = observe {
            check(it.composerOwnerId() == owner) { L10n.text("执行端身份已改变，请重新打开编辑") }
            if (placement == EditPlacement.IN_PLACE) it.readComposerTarget(context) else null
        }
        val choice = checkNotNull(next.deliveryChoice).copy(model = next.deliveryModel)
        val otherChoices = base?.choices?.choices.orEmpty().filterNot { it.ownerId == owner && it.runtimeId == next.runtimeId }
        val target = EditedTarget(
            ComposerTargetChoices(next.runtimeId, owner, otherChoices + ComposerRuntimeChoice(owner, next.runtimeId, choice), true),
            base?.revision,
        )
        val attachments = submission.attachments.map { file ->
            io(NativeOperation.CONVERSATION_WRITE) { it.uploadComposerAttachment(file.name, file.bytes) }
        }
        val turn = composeTurnRequest(submission.text, attachments.turnReferences(), choice)
        val reference = BindingMessageReference(current.conversation.runtimeId, current.conversation.id, submission.messageId)
        return io(NativeOperation.CONVERSATION_WRITE) {
            it.manageComposerInputs(ComposerInputOperation.RegisterEditSubmission(submissionId, context,
                ComposerInputContent(submission.text, attachments)))
            it.editMessageWithRuntime(reference, placement, next.runtimeId, next.deliveryModel, turn, submission.revision, target, submissionId)
        } to target
    }

    suspend fun readAttachment(current: DeliveredSnapshot, review: HistoryEditReview, index: Int): HistoryEditAttachmentContent {
        val original = checkNotNull(review.message)
        val block = original.blocks[index]
        val source = (block as? DeliveredBlock.Image)?.source
        val payload = (source as? DeliveredImageSource.Data)?.data
        val inline = when (payload) {
            is MessagePayload.Inline -> payload.text
            is MessagePayload.Deferred -> read {
                val loaded = it.messagePayloads(review.sourceRuntime, current.conversation.id, listOf(original.id))
                    .firstOrNull { message -> message.id == original.id }
                check(loaded?.stamp == original.stamp) { L10n.text("原消息已有更新") }
                val image = loaded?.blocks?.getOrNull(index) as? DeliveredBlock.Image
                ((image?.source as? DeliveredImageSource.Data)?.data as? MessagePayload.Inline)?.text
            }
            null -> null
        }
        val bytes = if (inline != null) Base64.getMimeDecoder().decode(inline) else read {
            it.readAttachment(review.sourceRuntime, current.conversation.id, original.id, index.toUInt()).bytes
        }
        check(block !is DeliveredBlock.Image || bytes.isNotEmpty()) { L10n.text("原图片内容为空") }
        return HistoryEditAttachmentContent(attachmentDisplayName(index, block), bytes)
    }

    private suspend fun <T> io(operation: NativeOperation, body: (VeluneApplication) -> T): T =
        hub.requests.call(peer, operation, conversationId(), body = body)

    private suspend fun <T> observe(body: (VeluneApplication) -> T): T =
        hub.requests.read(peer, NativeOperation.CONFIGURATION_READ, conversationId(), body = body)

    private suspend fun <T> read(body: (VeluneApplication) -> T): T =
        hub.requests.read(peer, NativeOperation.CONVERSATION_READ, conversationId(), body = body)
}

internal fun DeliveredMessage.originalAttachmentNames(): List<String> =
    blocks.mapIndexedNotNull { index, block ->
        if (block is DeliveredBlock.Image || block is DeliveredBlock.File) attachmentDisplayName(index, block) else null
    }

internal fun attachmentDisplayName(index: Int, block: DeliveredBlock): String = when (block) {
    is DeliveredBlock.File -> lastPathComponent(block.path).ifBlank { L10n.text("原附件") }
    is DeliveredBlock.Image -> when (val source = block.source) {
        is DeliveredImageSource.Path -> lastPathComponent(source.path).ifBlank { L10n.text("原消息图片 {0}.{1}", index + 1, imageExtension(block.mediaType)) }
        is DeliveredImageSource.Data -> L10n.text("原消息图片 {0}.{1}", index + 1, imageExtension(block.mediaType))
    }
    else -> L10n.text("原附件")
}

private fun imageExtension(mediaType: String?): String = when (mediaType?.lowercase()) {
    "image/jpeg" -> "jpg"
    "image/gif" -> "gif"
    "image/webp" -> "webp"
    "image/bmp" -> "bmp"
    "image/heic", "image/heif" -> "heic"
    "image/avif" -> "avif"
    "image/tiff" -> "tiff"
    else -> "png"
}
