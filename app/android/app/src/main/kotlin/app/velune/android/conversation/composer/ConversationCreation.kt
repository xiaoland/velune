package app.velune.android

import app.velune.bindings.application.ComposedTurn
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerCreation
import app.velune.bindings.application.ComposerInputOperation
import app.velune.bindings.application.ComposerInputState
import app.velune.bindings.application.ComposerInputUpdate
import app.velune.bindings.application.ComposerPromotion
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.CreatedConversationTurn
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.FirstTurnComposer
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.FirstTurnOutcome
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.composerDraftsForContext
import app.velune.bindings.application.draftConversationId
import app.velune.bindings.firstTurnResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** A first turn can already be accepted while moving its draft is still pending.
 * Only create() dispatches a turn. The other two paths never resend it.
 */
internal class ConversationCreation(
    private val conversation: ConversationModel,
    private val selection: ComposerTargetSelection,
) {
    private val composer get() = conversation.composer
    private val drafts get() = conversation.hub.drafts
    private val state get() = conversation.mutableState
    var pending: PendingComposerCreation? = null
        private set

    fun restore(saved: PendingComposerCreation?) {
        pending = saved
    }

    suspend fun create(
        destination: TurnDestination.Create,
        draft: ComposerInput,
        owner: String,
        choices: ComposerTargetChoices,
        next: NextTurn,
        turn: ComposedTurn,
        dispatch: TurnDispatch,
    ): SnapshotResult {
        val input = FirstTurnComposer(draft.id, owner, choices, destination.target.draftId?.let(::draftConversationId))
        val requestedFrom = conversation.snapshot
        logLoad("new_send_create_dispatched")
        val created = withContext(NonCancellable) {
            dispatch.send { device -> destination.submit(device, next, turn, input) }
        }
        logLoad("new_send_turn_received")
        conversation.onListChanged()
        val sourceKey = composer.composerKey
        rememberCreation(created, requestedFrom, input, destination.target.draftId)
        try {
            complete(input.ownerId, created.composer)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (created.turn is FirstTurnOutcome.NotSent) throw error
            conversation.scope.launch { composer.pollComposer() }
        }
        if (sourceKey != composer.composerKey) drafts.removePromotedInput(sourceKey, input.inputId)
        return firstTurnResult(created.turn)
    }

    private fun rememberCreation(
        result: CreatedConversationTurn,
        requestedFrom: DeliveredSnapshot?,
        input: FirstTurnComposer,
        draftId: String?,
    ) {
        val snapshot = result.created.snapshot ?: run {
            firstTurnResult(result.turn)
            error(L10n.text("设备没有返回新会话"))
        }
        pending = PendingComposerCreation(
            inputId = input.inputId,
            ownerId = input.ownerId,
            runtimeId = snapshot.conversation.runtimeId,
            conversationId = snapshot.conversation.id,
            choices = input.choices,
            draftId = draftId,
        )
        state.updateComposer { it.copy(ready = false, drafts = emptyList()) }
        // Persist before and after apply changes the cache key from draft to conversation.
        composer.cacheComposer()
        conversation.apply(result.created, requestedFrom)
        composer.cacheComposer()
    }

    suspend fun complete(owner: String, promoted: ComposerInputUpdate? = null) {
        val creation = pending ?: return
        check(creation.ownerId == owner) { L10n.text("新会话的执行来源不可用，输入已保留") }
        val previousKey = composer.composerKey
        if (conversation.snapshot == null && !attach(creation.runtimeId, creation.conversationId)) return
        val promotion = creation.promotion()
        val updated = promoted ?: conversation.io(NativeOperation.CONVERSATION_WRITE) {
            it.promoteComposerInput(promotion, composer.composerRevision)
        }
        val context = ComposerContextKey.Conversation(creation.ownerId, creation.conversationId)
        updated.state?.let { catalog ->
            state.updateComposer { it.copy(drafts = composerDraftsForContext(catalog.drafts, context, creation.inputId)) }
        }
        creation.choices?.let { choices ->
            val actual = updated.state?.targetFor(context) ?: error(L10n.text("设备没有返回新会话的目标配置"))
            if (selection.observePromotion(actual, choices)) composer.observeTarget(actual)
        }
        selection.clearBasis()
        promotion.sourceBinding(updated.state)?.let { source ->
            conversation.io(NativeOperation.CONVERSATION_WRITE) {
                it.manageComposerInputs(ComposerInputOperation.Forget(source))
            }
        }
        pending = null
        composer.cacheComposer()
        val originalKey = conversation.peer + "/" + (promotion.sourceDraftId ?: "new")
        if (previousKey != composer.composerKey) drafts.removePromotedInput(previousKey, creation.inputId)
        if (originalKey != previousKey && originalKey != composer.composerKey) {
            drafts.removePendingCreation(originalKey, creation)
        }
    }

    suspend fun follow(creation: ComposerCreation) {
        state.updateComposer { it.copy(ready = false, drafts = emptyList()) }
        val previousKey = composer.composerKey
        if (!attach(creation.runtimeId, creation.conversationId)) return
        selection.clearBasis()
        composer.cacheComposer()
        drafts.removePromotedInput(previousKey, creation.inputId)
    }

    private suspend fun attach(runtimeId: String, conversationId: String): Boolean {
        conversation.receiveTranscript {
            conversation.io(NativeOperation.CONVERSATION_READ) { it.readConversation(runtimeId, conversationId) }
        }
        if (conversation.snapshot?.conversation?.id != conversationId) return false
        conversation.retarget(ConversationTarget.Existing(runtimeId, conversationId, L10n.text("会话")))
        return true
    }
}

private fun PendingComposerCreation.promotion() = ComposerPromotion(
    inputId = inputId,
    ownerId = ownerId,
    conversationId = conversationId,
    runtimeId = runtimeId,
    choices = choices,
    sourceDraftId = draftId?.let(::draftConversationId),
)

internal fun ComposerPromotion.sourceBinding(directory: ComposerInputState?): ComposerContextKey? {
    val source = sourceDraftId?.let { ComposerContextKey.Conversation(ownerId, it) } ?: return null
    return source.takeIf { directory?.bindings?.any { it.context == source && it.inputId == inputId } == true }
}
