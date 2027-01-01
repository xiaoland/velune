package app.velune.android

import app.velune.bindings.application.ContinuationAssociation
import app.velune.bindings.application.ContinuationDispatch
import app.velune.bindings.application.continuationInputFailure
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.BindingException
import app.velune.bindings.application.FailureClass
import kotlinx.coroutines.CancellationException

internal fun List<ComposerAttachment>.turnReferences(): List<String> =
    map { "composer:" + it.id }

internal class ConversationSubmission(private val conversation: ConversationModel) {
    private val hub get() = conversation.hub
    private val peer get() = conversation.peer
    private val state get() = conversation.state
    private val snapshot get() = conversation.snapshot
    private val composer get() = conversation.composer

    private data class PendingAssociation(val conversationId: String, val recoveryId: String)
    private var associationRecovery: PendingAssociation? = null

    fun continuationFailure(result: SnapshotResult): String? {
        val receipt = result.continuation ?: return null
        val accepted = receipt.dispatch as? ContinuationDispatch.Accepted
        accepted?.diagnostic?.let {
            hub.problems.record(NativeOperation.SEND.wireName, ProblemLocation(peer, receipt.conversationId),
                IllegalStateException(L10n.diagnostic(it.message)))
        }
        val failure = continuationInputFailure(receipt) ?: return null
        val recovery = (receipt.association as? ContinuationAssociation.Pending)?.recoveryId
        if (recovery != null) {
            associationRecovery = PendingAssociation(receipt.conversationId, recovery)
            return L10n.text("{value} 再次提交可完成关联。", failure.message)
        }
        return L10n.diagnostic(failure.message)
    }

    fun send(text: String) {
        val current = state.value
        if (recoverAssociation() || current.running || !current.controls.canSend) return
        val destination = snapshot?.let { TurnDestination.Send(it) }
            ?: (conversation.target as? ConversationTarget.New)?.let { TurnDestination.Create(it) } ?: return
        if (destination is TurnDestination.Create) logLoad("new_send_clicked")
        submitDraft(text, destination)
    }

    fun queue(text: String) {
        val existing = snapshot ?: return
        if (recoverAssociation() || !state.value.controls.canQueue) return
        submitDraft(text, TurnDestination.Queue(existing))
    }

    fun steer(text: String) {
        val existing = snapshot ?: return
        val current = state.value
        if (!current.running || !current.controls.canSteer || !current.usesCurrentRuntime) return
        submitDraft(text, TurnDestination.Steer(existing))
    }

    private fun recoverAssociation(): Boolean {
        val existing = snapshot
        val pending = associationRecovery
        if (pending != null && existing?.conversation?.id == pending.conversationId) {
            conversation.act {
                conversation.io(NativeOperation.CONVERSATION_WRITE) {
                    it.recoverContinuationAssociation(existing.conversation.runtimeId, pending.conversationId, pending.recoveryId)
                }
                associationRecovery = null
                conversation.onListChanged()
            }
            return true
        }
        return false
    }

    private fun submitDraft(text: String, destination: TurnDestination) {
        val optimisticId = destination.optimisticSubmissionId
        if (!hub.canSubmitTurn()) return
        val current = state.value
        if (!current.inputReady || !current.composer.hasInput || current.composer.draft.trim() != text) return
        val next = current.execution.nextTurn ?: return
        if (destination.startsNewTurn && !next.canStart) return
        val submitted = composer.stageForDelivery() ?: return
        val outgoing = optimisticId?.let { id ->
            val outline = snapshot?.transcriptOutline
            OutgoingMessage(
                id, submitted.copy(text = text), outline?.lastOrNull()?.id,
                previousUserCount = outline?.size,
            )
        }
        conversation.act(outgoing, destination.followUp, turnSubmission = true) {
            val requestedFrom = snapshot
            val dispatch = TurnDispatch(conversation)
            val result = try {
                val input = composer.prepareDelivery() ?: run {
                    composer.restoreFailedInput(submitted, DeliveryFailure.NOT_SENT)
                    return@act
                }
                val turn = composeTurnRequest(text, submitted.attachments.turnReferences(),
                    current.execution.explicitTurnChoice, destination.startsNewTurn)
                when (destination) {
                    is TurnDestination.Create -> composer.createConversation(
                        destination, input, checkNotNull(current.execution.firstTurnChoices), next, turn, dispatch,
                    )
                    is TurnDestination.Existing -> dispatch.send {
                        destination.submit(it, next, turn)
                    }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                composer.reportDeliveryFailure(error)
                val diagnostic = error as? BindingException.Diagnostic
                if (!dispatch.started || diagnostic?.code != "message_delivery_accepted") {
                    val failure = if (dispatch.started && diagnostic?.failureClass == FailureClass.OUTCOME_UNKNOWN)
                        DeliveryFailure.UNKNOWN else DeliveryFailure.NOT_SENT
                    composer.restoreFailedInput(submitted, failure)
                    throw error
                }
                hub.problems.record(
                    NativeOperation.SEND.wireName, ProblemLocation(peer, snapshot?.conversation?.id), error,
                )
                null
            }
            conversation.onListChanged()
            val incomplete = result?.let(::continuationFailure)
            if (incomplete != null) {
                if (result.snapshot != null) conversation.apply(result, requestedFrom)
                val failure = if (result.continuation?.dispatch is ContinuationDispatch.Unknown)
                    DeliveryFailure.UNKNOWN else DeliveryFailure.NOT_SENT
                composer.restoreFailedInput(submitted, failure)
                composer.flushComposer()
                throw IllegalStateException(incomplete)
            }
            if (outgoing != null) conversation.acceptOutgoing(result, requestedFrom)
            else conversation.acceptFollowUp(result, requestedFrom)
            composer.finishDelivery()
            if (destination is TurnDestination.Create) conversation.onFirstSend(destination.target)
        }
    }
}
