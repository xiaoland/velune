package app.velune.android

import app.velune.bindings.application.SendQueueOperation
import app.velune.bindings.conversation.ContextPreparation
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.QueueWait
import app.velune.bindings.conversation.QueuedMessage

data class SendQueueState(
    val messages: List<QueuedMessage> = emptyList(),
    val pause: QueuePause? = null,
    val wait: QueueWait? = null,
    val preparation: ContextPreparation? = null,
    val changesInProgress: Set<String> = emptySet(),
    val notice: String? = null,
    val withdrawSyncing: Boolean = false,
    val withdrawal: QueueWithdrawal? = null,
) {
    internal val reorderable: IntRange
        get() {
            val rows = messages.mapIndexedNotNull { index, message ->
                index.takeIf { message.actions.moves.any { move -> move.enabled } }
            }
            val first = rows.minOrNull() ?: return IntRange.EMPTY
            return first..rows.max()
        }

    internal fun move(from: Int, to: Int): SendQueueOperation.Move? {
        if (from == to || from !in messages.indices || to !in messages.indices || changesInProgress.isNotEmpty()) return null
        return messages[from].moveCommand(to)
    }

    internal val awaitingResume: Boolean
        get() = pause != null && pause != QueuePause.DELIVERY_UNKNOWN &&
            wait != QueueWait.DELIVERY_CONFIRMATION && messages.isNotEmpty() && messages.none { it.deliveryLocked } &&
            preparation?.let { it.isPreparing || it.isDispatching || it.canRetrySummary } != true
}
