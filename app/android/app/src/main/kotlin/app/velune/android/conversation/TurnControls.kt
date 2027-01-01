package app.velune.android

import app.velune.bindings.application.DeliveredSnapshot
import app.velune.bindings.conversation.ControlHandoff
import app.velune.bindings.conversation.FailureNotice
import app.velune.bindings.conversation.InputAccess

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
    val failureNotice: FailureNotice? = null,
) {
    val acceptsInput: Boolean
        get() = inputAccess == InputAccess.EDITABLE &&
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
        )
    }
}
