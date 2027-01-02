package app.velune.android

import app.velune.bindings.application.ContinuationAssociation
import app.velune.bindings.application.ContinuationDispatch
import app.velune.bindings.application.FirstTurnOutcome
import app.velune.bindings.application.submissionOutcome
import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerSubmissionStatus
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.conversation.InputAccess
import kotlinx.coroutines.CancellationException

internal fun List<ComposerAttachment>.turnReferences(): List<String> =
    map { "composer:" + it.id }

internal class ConversationSubmission(private val conversation: ConversationModel) {
    private val hub get() = conversation.hub
    private val peer get() = conversation.peer
    private val state get() = conversation.state
    private val snapshot get() = conversation.snapshot
    private val composer get() = conversation.composer

    private data class PendingAssociation(val conversationId: String, val recoveryId: String, val attempt: ProblemAttempt?)
    private var associationRecovery: PendingAssociation? = null

    private suspend fun continuationFailure(result: SnapshotResult, attempt: ProblemAttempt?): String? {
        val receipt = result.continuation ?: return null
        val accepted = receipt.dispatch as? ContinuationDispatch.Accepted
        accepted?.diagnostic?.let {
            hub.problems.fail(attempt?.withConversation(receipt.conversationId), it)
        }
        val failure = when (val outcome = submissionOutcome(result)) {
            is FirstTurnOutcome.NotSent -> outcome.failure
            is FirstTurnOutcome.Unknown -> outcome.failure
            else -> return null
        }
        hub.problems.fail(attempt?.withConversation(receipt.conversationId), failure)
        val recovery = (receipt.association as? ContinuationAssociation.Pending)?.recoveryId
        if (recovery != null) {
            associationRecovery = PendingAssociation(receipt.conversationId, recovery, attempt?.withConversation(receipt.conversationId))
            return L10n.text("{value} 再次提交可完成关联。", failure.message)
        }
        return L10n.diagnostic(failure.message)
    }

    fun send(text: String) {
        val current = state.value
        if (recoverAssociation() || current.running || !current.controls.canSend) return
        val id = newComposerSubmissionId()
        val destination = snapshot?.let { TurnDestination.Send(it, id) }
            ?: (conversation.target as? ConversationTarget.New)?.let { TurnDestination.Create(it, id) } ?: return
        if (destination is TurnDestination.Create) logLoad("new_send_clicked")
        submitDraft(text, destination)
    }

    fun queue(text: String) {
        val existing = snapshot ?: return
        if (recoverAssociation() || !state.value.controls.canQueue) return
        submitDraft(text, TurnDestination.Queue(existing, newComposerSubmissionId()))
    }

    fun steer(text: String) {
        val existing = snapshot ?: return
        val current = state.value
        if (!current.running || !current.controls.canSteer || !current.usesCurrentRuntime) return
        submitDraft(text, TurnDestination.Steer(existing, newComposerSubmissionId()))
    }

    private fun recoverAssociation(): Boolean {
        val existing = snapshot
        val pending = associationRecovery
        if (pending != null && existing?.conversation?.id == pending.conversationId) {
            conversation.act {
                val retry = hub.problems.retry(pending.attempt)
                try {
                    hub.requests.callOwned(peer, NativeOperation.CONVERSATION_WRITE, pending.conversationId) {
                        it.recoverContinuationAssociation(existing.conversation.runtimeId, pending.conversationId, pending.recoveryId)
                    }
                    hub.problems.recover(retry)
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    hub.problems.fail(retry, error)
                    throw error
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
        val current = state.value
        if (!current.inputReady || !current.composer.hasInput || current.composer.draft.trim() != text) return
        val externalQueue = destination is TurnDestination.Queue && current.controls.inputAccess == InputAccess.EXTERNAL_QUEUE
        val next = current.execution.nextTurn.takeUnless { externalQueue }
        if (!externalQueue && (next == null || destination.startsNewTurn && !next.canStart)) return
        if (conversation.deferSubmission()) {
            val existing = destination as? TurnDestination.Existing ?: return
            val turn = composeTurnRequest(text, current.composer.attachments.turnReferences(), current.execution.explicitTurnChoice.takeUnless { externalQueue })
            val command = existing.deferred(next, turn) ?: return
            conversation.enqueueLocal(command, current.composer)
            return
        }
        val submitted = composer.stageForDelivery(destination.submissionId) ?: return
        val outgoing = optimisticId?.let { id ->
            val outline = snapshot?.transcriptOutline
            OutgoingMessage(
                id, submitted.copy(text = text), outline?.lastOrNull()?.id,
                previousUserCount = outline?.size,
            )
        }
        conversation.act(outgoing, destination.followUp, turnSubmission = true) {
            val requestedFrom = snapshot
            val attempt = hub.problems.begin(NativeOperation.SEND.wireName, "发送消息",
                ProblemLocation(peer, snapshot?.conversation?.id), destination.submissionId)
            val dispatch = TurnDispatch(conversation)
            val result = try {
                val input = composer.prepareDelivery(destination.submissionId, submitted)
                val turn = composeTurnRequest(text, submitted.attachments.turnReferences(),
                    current.execution.explicitTurnChoice.takeUnless { externalQueue }, destination.startsNewTurn)
                when (destination) {
                    is TurnDestination.Create -> composer.creation.create(
                        destination, input, checkNotNull(composer.ownerForDelivery), checkNotNull(current.execution.firstTurnChoices), checkNotNull(next), turn, dispatch,
                    )
                    is TurnDestination.Existing -> dispatch.send {
                        destination.submit(it, next, turn)
                    }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                hub.problems.fail(attempt?.withConversation(snapshot?.conversation?.id), error)
                composer.reportDeliveryFailure(error)
                conversation.markOutgoingUnconfirmed(destination.submissionId)
                val receipt = try {
                    composer.querySubmission(destination.submissionId)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    null
                }
                if (receipt?.status != ComposerSubmissionStatus.ACCEPTED) {
                    when (receipt?.status) {
                        ComposerSubmissionStatus.NOT_SENT -> throw error
                        ComposerSubmissionStatus.UNKNOWN -> error(L10n.text("发送结果未知，请先核对会话和草稿。不会自动重发。"))
                        else -> error(L10n.text("发送结果待核对；不会自动重发。"))
                    }
                }
                null
            } finally {
                composer.completeSubmissionAttempt(destination.submissionId)
            }
            val incomplete = result?.let { continuationFailure(it, attempt) }
            if (incomplete != null) {
                if (result.snapshot != null) conversation.apply(result, requestedFrom)
                conversation.onListChanged()
                throw IllegalStateException(incomplete)
            }
            if (outgoing != null) conversation.acceptOutgoing(result, requestedFrom)
            else result?.let { conversation.apply(it, requestedFrom) }
            conversation.onListChanged()
            if (destination is TurnDestination.Create) conversation.onFirstSend(destination.target)
        }
    }
}
