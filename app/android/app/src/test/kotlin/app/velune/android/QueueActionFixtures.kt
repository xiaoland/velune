package app.velune.android

import app.velune.bindings.conversation.QueuedMessageActionReview
import app.velune.bindings.conversation.QueuedMessageActions
import app.velune.bindings.conversation.QueuedMessageMoveReview

internal fun queueActionReview(
    enabled: Boolean,
    revision: ULong? = null,
    operationId: String? = null,
    reason: String? = if (enabled) null else "核心审查不可用",
) = QueuedMessageActionReview(
    enabled = enabled,
    disabledReason = reason,
    expectedRevision = revision,
    operationId = operationId,
)

internal fun queueMoveReview(
    rowIndex: UInt,
    operationIndex: UInt,
    revision: ULong,
    enabled: Boolean = true,
    reason: String? = if (enabled) null else "核心审查不可移动",
) = QueuedMessageMoveReview(
    rowIndex = rowIndex,
    operationIndex = operationIndex,
    expectedRevision = revision,
    enabled = enabled,
    disabledReason = reason,
)

internal fun localQueueActions(
    revision: ULong,
    moves: List<QueuedMessageMoveReview> = emptyList(),
    steerEnabled: Boolean = true,
    steerReason: String? = if (steerEnabled) null else "核心审查不可插入",
) = QueuedMessageActions(
    edit = queueActionReview(true, revision),
    withdraw = queueActionReview(true, revision),
    remove = queueActionReview(true, revision),
    steer = queueActionReview(steerEnabled, revision, reason = steerReason),
    retryUnknown = queueActionReview(false),
    discardUnknown = queueActionReview(false),
    moves = moves,
)
