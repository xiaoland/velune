package app.velune.android

import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.TranscriptCursor
import app.velune.bindings.application.TranscriptDeliveryDisposition
import app.velune.bindings.application.TranscriptDeliveryPosition
import app.velune.bindings.application.classifyTranscriptDelivery

internal class ConversationTranscript(
    private val classify: (
        TranscriptDeliveryPosition?, TranscriptDeliveryPosition, TranscriptCursor?, Boolean,
    ) -> TranscriptDeliveryDisposition = ::classifyTranscriptDelivery,
    private val echo: SubmissionEcho = CoreSubmissionEcho,
) {
    var snapshot: DeliveredSnapshot? = null
        private set
    var needsFullSnapshot = false
        private set
    private var messages: Map<String, DeliveredMessage> = emptyMap()
    private var payloads: Map<String, DeliveredMessage> = emptyMap()

    fun install(next: DeliveredSnapshot, requestedFrom: DeliveredSnapshot?): Boolean {
        val previous = snapshot
        val disposition = classify(previous?.deliveryPosition(), next.deliveryPosition(), next.base, previous === requestedFrom)
        when (disposition) {
            TranscriptDeliveryDisposition.IGNORE -> return false
            TranscriptDeliveryDisposition.READ_FULL -> {
                needsFullSnapshot = true
                return false
            }
            TranscriptDeliveryDisposition.APPLY_DELTA, TranscriptDeliveryDisposition.REPLACE -> Unit
        }
        val fresh = next.messages.associateBy { it.id }
        val order = next.messageIds.toSet()
        val nextMessages = if (disposition == TranscriptDeliveryDisposition.REPLACE) fresh else (messages + fresh).filterKeys { it in order }
        if (order.size != next.messageIds.size || fresh.size != next.messages.size ||
            !order.containsAll(fresh.keys) || nextMessages.size != order.size
        ) {
            needsFullSnapshot = true
            return false
        }
        payloads = if (previous?.sharesDeliveryGeneration(next) == true) {
            payloads.filter { (id, loaded) -> nextMessages[id]?.stamp == loaded.stamp }
        } else emptyMap()
        needsFullSnapshot = false
        messages = nextMessages
        snapshot = next
        return true
    }

    fun message(id: String): DeliveredMessage? = payloads[id] ?: messages[id]

    fun installPayloads(requestedFrom: DeliveredSnapshot, loaded: List<DeliveredMessage>): Boolean {
        val shown = snapshot ?: return false
        if (!shown.sharesDeliveryGeneration(requestedFrom)) return false
        payloads = payloads + loaded.filter { messages[it.id]?.stamp == it.stamp }.associateBy { it.id }
        return true
    }

    fun entries(): List<TranscriptEntry> = snapshot?.let {
        transcriptEntries(it.transcriptItems, it.transcriptTurns, ::message)
    }.orEmpty()

    fun reconcile(outgoing: OutgoingMessage?, justAcknowledged: Boolean): OutgoingMessage? {
        val current = snapshot ?: return outgoing
        return outgoing?.reconcile(current, messages, justAcknowledged, echo)
    }

    fun project(
        state: ConversationState,
        outgoing: OutgoingMessage?,
        justAcknowledged: Boolean,
    ): ConversationState {
        val next = requireNotNull(snapshot)
        return state.copy(
            conversation = next.conversation,
            runState = next.runState,
            stopTarget = next.stopTarget,
            usage = next.usage,
            transcript = state.transcript.copy(
                entries = entries(),
                live = next.transcriptTurns.lastOrNull()?.segments?.lastOrNull()?.live,
                hasRunningSegment = next.transcriptTurns.lastOrNull()?.segments?.lastOrNull()?.isRunning == true,
                latestReadMessageId = next.conversation.contentVersion?.messageId ?: next.messageIds.lastOrNull(),
                payloadRequests = state.transcript.payloadRequests.filter { (id, request) ->
                    request.generation == next.cursor.generation && messages[id]?.stamp == request.stamp
                },
                editable = next.followUp.editable.associateBy { it.messageId },
                canFork = next.followUp.canFork,
            ),
            outgoing = reconcile(outgoing, justAcknowledged),
            interactions = next.pendingInteractions,
            takeoverFailure = state.takeoverFailure?.takeIf {
                it.request.runtimeId == next.contextRuntimeId && it.request.conversationId == next.conversation.id &&
                    it.request.owner == next.followUp.externalController
            },
            controls = TurnControls.from(next),
            contextRuntimeId = next.contextRuntimeId,
            execution = state.execution.copy(canSwitch = next.actions.canSwitch),
            collaboration = state.collaboration.copy(
                subAgents = next.subAgents,
                collaborators = next.collaborators,
                canStopSubAgents = next.followUp.canStopSubAgents,
            ),
            queue = state.queue.copy(
                messages = next.followUp.queue,
                pause = next.followUp.paused,
                wait = next.followUp.waiting,
                preparation = next.followUp.contextPreparation,
            ),
        )
    }

    private fun DeliveredSnapshot.deliveryPosition() =
        TranscriptDeliveryPosition(contextRuntimeId, conversation.id, cursor)

    private fun DeliveredSnapshot.sharesDeliveryGeneration(other: DeliveredSnapshot) =
        contextRuntimeId == other.contextRuntimeId && conversation.id == other.conversation.id &&
            cursor.generation == other.cursor.generation
}
