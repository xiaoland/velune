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

internal sealed class TurnDestination(val submissionId: String, val followUp: FollowUpSubmission?) {
    val startsNewTurn: Boolean get() = this !is Steer
    val optimisticSubmissionId: String? get() = submissionId.takeIf { followUp == null }

    class Create(val target: ConversationTarget.New, submissionId: String) : TurnDestination(submissionId, null) {
        fun submit(
            device: VeluneApplication,
            next: NextTurn,
            turn: ComposedTurn,
            composer: FirstTurnComposer,
        ): CreatedConversationTurn {
            val project = target.takeIf { it.nativeProject }?.projectId
            return device.createConversationWithTurn(
                next.runtimeId, target.cwd.takeIf { project == null }, project, next.deliveryModel,
                FirstTurn(submissionId, next.runtimeId, turn, composer),
            )
        }
    }

    sealed class Existing(val snapshot: DeliveredSnapshot, submissionId: String, followUp: FollowUpSubmission?) :
        TurnDestination(submissionId, followUp) {
        protected val source get() = snapshot.conversation
        abstract fun submit(device: VeluneApplication, next: NextTurn?, turn: ComposedTurn): SnapshotResult
    }

    class Send(snapshot: DeliveredSnapshot, submissionId: String) : Existing(snapshot, submissionId, null) {
        override fun submit(device: VeluneApplication, next: NextTurn?, turn: ComposedTurn) =
            device.sendTurn(
                sourceRuntimeId = source.runtimeId,
                conversationId = source.id,
                targetRuntimeId = checkNotNull(next).runtimeId,
                selection = next.deliveryModel,
                turn = turn,
                submissionId = submissionId,
            )
    }

    class Queue(snapshot: DeliveredSnapshot, submissionId: String) : Existing(snapshot, submissionId, FollowUpSubmission.QUEUE) {
        override fun submit(device: VeluneApplication, next: NextTurn?, turn: ComposedTurn) =
            device.sendQueue(
                runtimeId = snapshot.contextRuntimeId,
                conversationId = source.id,
                operation = SendQueueOperation.Add(
                    sourceRuntimeId = source.runtimeId,
                    targetRuntimeId = next?.runtimeId ?: snapshot.contextRuntimeId,
                    selection = next?.deliveryModel,
                    turn = turn,
                ),
                submissionId = submissionId,
            )
    }

    class Steer(snapshot: DeliveredSnapshot, submissionId: String) : Existing(snapshot, submissionId, FollowUpSubmission.STEER) {
        override fun submit(device: VeluneApplication, next: NextTurn?, turn: ComposedTurn) =
            device.steerTurn(
                runtimeId = source.runtimeId,
                conversationId = source.id,
                turn = turn,
                targetRuntimeId = checkNotNull(next).runtimeId,
                submissionId = submissionId,
            )
    }
}

internal class TurnDispatch(private val conversation: ConversationModel) {
    suspend fun <T> send(operation: (VeluneApplication) -> T): T =
        conversation.hub.requests.callOwned(conversation.peer, NativeOperation.SEND, conversation.snapshot?.conversation?.id, operation)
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
