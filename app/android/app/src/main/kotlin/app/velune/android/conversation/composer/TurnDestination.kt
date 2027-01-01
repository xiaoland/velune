package app.velune.android

import app.velune.bindings.VeluneApplication
import app.velune.bindings.application.ComposedTurn
import app.velune.bindings.application.CreatedConversationTurn
import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.application.FirstTurn
import app.velune.bindings.application.FirstTurnComposer
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.application.SnapshotResult
import app.velune.bindings.application.TurnChoice
import java.util.UUID

private fun newSubmissionId() = "submission:" + UUID.randomUUID()

internal sealed class TurnDestination(val followUp: FollowUpSubmission?) {
    val startsNewTurn: Boolean get() = this !is Steer
    open val optimisticSubmissionId: String? get() = null

    class Create(val target: ConversationTarget.New) : TurnDestination(null) {
        override val optimisticSubmissionId = newSubmissionId()

        fun submit(
            device: VeluneApplication,
            next: NextTurn,
            turn: ComposedTurn,
            composer: FirstTurnComposer,
        ): CreatedConversationTurn {
            val project = target.takeIf { it.nativeProject }?.projectId
            return device.createConversationWithTurn(
                next.runtimeId, target.cwd.takeIf { project == null }, project, next.deliveryModel,
                FirstTurn(optimisticSubmissionId, next.runtimeId, turn, composer),
            )
        }
    }

    sealed class Existing(val snapshot: DeliveredSnapshot, followUp: FollowUpSubmission?) : TurnDestination(followUp) {
        protected val source get() = snapshot.conversation
        abstract fun submit(device: VeluneApplication, next: NextTurn, turn: ComposedTurn): SnapshotResult
    }

    class Send(snapshot: DeliveredSnapshot) : Existing(snapshot, null) {
        override val optimisticSubmissionId = newSubmissionId()

        override fun submit(device: VeluneApplication, next: NextTurn, turn: ComposedTurn) =
            device.sendTurn(
                sourceRuntimeId = source.runtimeId,
                conversationId = source.id,
                targetRuntimeId = next.runtimeId,
                selection = next.deliveryModel,
                turn = turn,
                submissionId = optimisticSubmissionId,
            )
    }

    class Queue(snapshot: DeliveredSnapshot) : Existing(snapshot, FollowUpSubmission.QUEUE) {
        private val queueSubmissionId = UUID.randomUUID().toString()

        override fun submit(device: VeluneApplication, next: NextTurn, turn: ComposedTurn) =
            device.sendQueue(
                runtimeId = snapshot.contextRuntimeId,
                conversationId = source.id,
                operation = SendQueueOperation.Add(
                    sourceRuntimeId = source.runtimeId,
                    targetRuntimeId = next.runtimeId,
                    selection = next.deliveryModel,
                    turn = turn,
                ),
                submissionId = queueSubmissionId,
            )
    }

    class Steer(snapshot: DeliveredSnapshot) : Existing(snapshot, FollowUpSubmission.STEER) {
        override fun submit(device: VeluneApplication, next: NextTurn, turn: ComposedTurn) =
            device.steerTurn(
                runtimeId = source.runtimeId,
                conversationId = source.id,
                turn = turn,
                targetRuntimeId = next.runtimeId,
            )
    }
}

// A draft sync failure happens before delivery. Only a dispatched request can have an unknown outcome.
internal class TurnDispatch(private val conversation: ConversationModel) {
    var started = false
        private set

    suspend fun <T> send(operation: (VeluneApplication) -> T): T {
        started = true
        return conversation.io(NativeOperation.SEND, operation)
    }
}

internal fun composeTurnRequest(
    text: String,
    attachments: List<String>,
    choice: TurnChoice?,
    startsNewTurn: Boolean = true,
): ComposedTurn = ComposedTurn(
    text = text,
    effort = if (startsNewTurn) choice?.effort else null,
    permissionMode = choice?.permissionMode,
    attachments = attachments,
)
