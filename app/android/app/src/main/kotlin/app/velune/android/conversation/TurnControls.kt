package app.velune.android

import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.conversation.ControlHandoff
import app.velune.bindings.conversation.FailureNotice
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.ExternalController
import app.velune.bindings.conversation.InteractionReplyAccess

data class TurnControls(
    val canSend: Boolean = true,
    val inputAccess: InputAccess = InputAccess.EDITABLE,
    val canCancel: Boolean = false,
    val canCompact: Boolean = false,
    val controlHandoff: ControlHandoff? = null,
    val guestConnectionLost: Boolean = false,
    val canQueue: Boolean = false,
    val canSteer: Boolean = false,
    val canResume: Boolean = false,
    val isCompacting: Boolean = false,
    val externalController: ExternalController? = null,
    val failureNotice: FailureNotice? = null,
    val interactionReplies: List<InteractionReplyAccess> = emptyList(),
) {
    val acceptsInput: Boolean
        get() = (inputAccess == InputAccess.EDITABLE || inputAccess == InputAccess.EXTERNAL_QUEUE) &&
            controlHandoff != ControlHandoff.RELEASING && controlHandoff != ControlHandoff.RELEASED

    companion object {
        internal fun from(next: DeliveredSnapshot) = TurnControls(
            canSend = next.actions.canSend,
            inputAccess = next.actions.inputAccess,
            canCompact = next.followUp.canCompact,
            controlHandoff = next.followUp.controlHandoff,
            guestConnectionLost = next.followUp.guestConnectionLost,
            canCancel = next.actions.canCancel,
            canQueue = next.followUp.canQueue,
            canSteer = next.followUp.canSteer,
            canResume = next.followUp.canResume,
            isCompacting = next.followUp.isCompacting,
            failureNotice = next.followUp.failureNotice,
            externalController = next.followUp.externalController,
            interactionReplies = next.followUp.interactionReplies,
        )
    }
}
