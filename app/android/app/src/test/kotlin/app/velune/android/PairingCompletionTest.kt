package app.velune.android

import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.remote.PairingPhase
import app.velune.bindings.remote.PairingStatus
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PairingCompletionTest {
    private val waiting = PairingStatus(
        "first", "device", "Mac", PairingPhase.AWAITING_APPROVAL, "12345678", 100uL,
    )

    @Test
    fun oldScreenCannotFollowOrCancelAnotherInvitationForTheSameDevice() {
        val replacement = waiting.copy(attemptId = "second")
        assertNull(waiting.currentIn(listOf(replacement)))
        assertNull(waiting.currentIn(listOf(waiting.copy(peerId = "other"))))
        val granted = waiting.copy(phase = PairingPhase.GRANTED)
        assertEquals(granted, waiting.currentIn(listOf(granted)))
    }

    @Test
    fun approvalWinningCancellationRequiresAcknowledgementBeforeOpening() {
        val granted = waiting.copy(phase = PairingPhase.GRANTED)
        val confirmed = ContactConfirmation.Confirmed(waiting.attemptId)
        assertEquals(PairingCompletion.OPEN, granted.completion(confirmed, cancelRequested = false))
        assertEquals(PairingCompletion.ACKNOWLEDGE_GRANT, granted.completion(confirmed, cancelRequested = true))
        assertNull(granted.completion(ContactConfirmation.Confirmed("previous"), cancelRequested = true))
        assertNull(waiting.completion(confirmed, cancelRequested = true))
    }

    @Test
    fun onlyAnUngrantedTerminalStatusClosesACancelledAttempt() {
        for (phase in listOf(PairingPhase.REJECTED, PairingPhase.EXPIRED, PairingPhase.DISCONNECTED)) {
            val ended = waiting.copy(phase = phase)
            assertNull(ended.completion(null, cancelRequested = false))
            assertEquals(PairingCompletion.CANCELLED, ended.completion(null, cancelRequested = true))
        }
    }
}
