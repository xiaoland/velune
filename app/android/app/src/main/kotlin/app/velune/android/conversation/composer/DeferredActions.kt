package app.velune.android

import app.velune.bindings.application.Command
import app.velune.bindings.application.ComposedTurn
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.remote.ControllerPhase
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

// Queue only actions that can be addressed from the already displayed session.
// A steer has no stable turn identifier and must not target a later turn.
internal fun TurnDestination.Existing.deferred(next: NextTurn?, turn: ComposedTurn): Command? {
    val source = snapshot.conversation
    return when (this) {
        is TurnDestination.Send -> Command.SendTurn(
            submissionId = null, sourceRuntimeId = source.runtimeId, conversationId = source.id,
            targetRuntimeId = checkNotNull(next).runtimeId, selection = next.deliveryModel, turn = turn,
        )
        is TurnDestination.Queue -> Command.EditSendQueue(
            submissionId = null, runtimeId = snapshot.contextRuntimeId, conversationId = source.id,
            operation = SendQueueOperation.Add(source.runtimeId, next?.runtimeId ?: snapshot.contextRuntimeId, next?.deliveryModel, turn),
        )
        is TurnDestination.Steer -> null
    }
}

internal fun ConversationModel.deferSubmission(): Boolean {
    val current = state.value
    val remote = hub.state.value
    return !hub.canSubmitTurn() || current.transcript.disconnected || current.composer.disconnected ||
        remote?.controllers?.none { it.peerId == peer && it.phase == ControllerPhase.CONNECTED } != false ||
        remote.outbox.any { it.peerId == peer && it.conversationId == current.conversation?.id && !it.needsAttention }
}

internal fun ConversationModel.enqueueLocal(command: Command, input: ComposerState? = null, stop: String? = null) {
    val session = snapshot?.conversation ?: return
    val unchanged = composer.pendingClear()
    mutableState.update { it.copy(submittingTurn = input != null || it.submittingTurn, pendingStop = stop ?: it.pendingStop, failure = null) }
    scope.launch {
        try {
            hub.perform { it.enqueueOperation(peer, session.title.localizedText, command) }
            if (input != null && unchanged()) composer.queued(input)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            mutableState.update { it.copy(failure = error.describe()) }
        } finally {
            mutableState.update {
                it.copy(submittingTurn = input == null && it.submittingTurn,
                    pendingStop = it.pendingStop.takeUnless { target -> stop != null && target == stop })
            }
        }
    }
}
