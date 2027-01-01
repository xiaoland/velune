package app.velune.android

import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerCreation
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputOperation
import app.velune.bindings.application.ComposerInputState
import app.velune.bindings.application.ComposerInputUpdate
import app.velune.bindings.application.ComposerTarget
import app.velune.bindings.application.ComposerTargetBasis
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.ComposerTargetRequest
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.SnapshotResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async

internal suspend fun ConversationModel.readComposerDirectory(revision: ULong?): ComposerInputUpdate {
    val update = observe {
        logLoad("composer_directory_request")
        it.manageComposerInputs(ComposerInputOperation.Read(revision))
    }
    if (revision == null) logLoad("composer_directory_received")
    return update
}

internal fun ComposerInputState.draftFor(context: ComposerContextKey): SharedDraftVersion {
    val binding = bindings.firstOrNull { it.context == context }
    return SharedDraftVersion(binding, binding?.let { row -> inputs.first { it.id == row.inputId } })
}

internal fun ComposerInputState.targetFor(context: ComposerContextKey): ComposerTarget? =
    targets.firstOrNull { it.context == context }

// Creation records may outlive the binding that promoted the draft.
internal fun ComposerInputState.creationFor(inputId: String?, after: ULong): ComposerCreation? =
    creations.firstOrNull { creation ->
        creation.inputId == inputId && creation.ownerId == ownerId && creation.revision > after &&
            bindings.any { binding ->
                binding.inputId == creation.inputId &&
                    binding.context == ComposerContextKey.Conversation(ownerId, creation.conversationId)
            }
    }

/** The target captured before reading the directory. A retarget invalidates this read. */
internal class ComposerRefresh(val owner: String, val request: ComposerTargetRequest) {
    val context = request.conversationId?.let { ComposerContextKey.Conversation(owner, it) }
        ?: ComposerContextKey.NewConversation

    fun deliveredBasis(
        initial: SnapshotResult?,
        current: DeliveredSnapshot?,
        choices: ComposerTargetChoices,
    ): ComposerTargetBasis? {
        val basis = initial?.composerTargetBasis ?: return null
        val delivered = initial.snapshot ?: return null
        if (current == null) return null
        // 历史页还携带了当时的控制权。另一端接手不一定改变模型或轮次。
        if (current !== delivered && (basis.historyInput != null ||
                delivered.modelRecordKey != current.modelRecordKey || delivered.transcriptTurns != current.transcriptTurns)) return null
        return basis.takeIf {
            it.request == request && it.ownerId == owner && it.context == context &&
                it.defaultRuntimeId == current.contextRuntimeId &&
                it.input.runtimeId == (choices.runtimeId ?: it.defaultRuntimeId) &&
                (choices.runtimeOwnerId == null || choices.runtimeOwnerId == owner)
        }
    }
}

internal class OpeningBasis(
    val request: ComposerTargetRequest,
    val result: Deferred<Result<ComposerTargetBasis>>,
)

// A speculative read fails only when the matching target consumes it.
internal fun <T> CoroutineScope.prefetchComposer(read: suspend () -> T): Deferred<Result<T>> =
    async {
        try {
            Result.success(read())
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            Result.failure(error)
        }
    }
