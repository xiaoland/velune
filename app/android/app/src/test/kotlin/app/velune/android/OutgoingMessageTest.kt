package app.velune.android

import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.MessageIdentityConfirmation
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TranscriptOutlineEntry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OutgoingMessageTest {
    private val outgoing = OutgoingMessage("submission:test", ComposerInputContent("same prompt", emptyList()), "anchor")
    @Test
    fun pendingSendShowsTheBubbleAndProgressBeforeTheWriteCanRunWithoutInventingAStopTarget() {
        val draft = ConversationState(composer = ComposerState(draft = outgoing.content.text))
        val pending = draft.beginTurnSubmission(outgoing)
        assertEquals("", pending.composer.draft)
        assertEquals(outgoing, pending.outgoing)
        assertTrue(pending.submittingTurn)
        assertEquals(RunState.IDLE, pending.runState)
        assertNull(pending.stopTarget)
        assertEquals(L10n.text("正在发送"), pending.submissionProgress)
        assertNull(pending.workStatus(null))
        val previous = TranscriptEntry.Message("answer", messages.getValue("older").copy(role = MessageRole.ASSISTANT))
        val accepted = pending.copy(
            outgoing = outgoing.copy(acknowledged = true),
            transcript = TranscriptState(entries = listOf(previous)),
        )
        assertNull(accepted.workStatus(null))
        val running = accepted.copy(runState = RunState.RUNNING)
        assertEquals(L10n.text("正在处理"), running.workStatus(null))
        assertNull(running.copy(outgoing = null).workStatus(null))
        assertNull(running.copy(transcript = TranscriptState(disconnected = true)).workStatus(null))
        val failed = pending.recoverFailedDelivery(outgoing.content, DeliveryFailure.NOT_SENT)
        assertEquals(outgoing.content.text, failed.composer.draft)
        assertNull(failed.outgoing)
        assertNull(failed.workStatus(null))
        assertEquals(draft.composer, draft.beginTurnSubmission(null).composer)
    }

    @Test
    fun queueAndInsertionMakeRoomForTheNextDraftBeforeTheHostReplies() {
        for (action in listOf(FollowUpSubmission.QUEUE, FollowUpSubmission.STEER)) {
            val running = ConversationState(runState = RunState.RUNNING, stopTarget = "old",
                composer = ComposerState(draft = outgoing.content.text))
            val pending = running.beginTurnSubmission(null, action)
            assertTrue(pending.pendingOperation)
            assertEquals(action.progress, pending.pendingLabel)
            assertEquals(outgoing.content, pending.pendingInput?.content)
            assertEquals("", pending.composer.draft)
            assertTrue(pending.queue.messages.isEmpty())
            assertNull(pending.outgoing)
            assertEquals("old", pending.stopTarget)
            val retyped = pending.copy(composer = running.composer)
            assertEquals(outgoing.content, retyped.finishFollowUp().composer.content)
            assertNull(retyped.finishFollowUp().pendingInput)
            val edited = pending.copy(composer = ComposerState(draft = "next"))
            val rejected = edited.recoverFailedDelivery(outgoing.content, DeliveryFailure.NOT_SENT)
            assertEquals("next\n\nsame prompt", rejected.composer.draft)
            assertNull(rejected.pendingInput)
            val unknown = edited.recoverFailedDelivery(outgoing.content, DeliveryFailure.UNKNOWN)
            assertEquals("next", unknown.composer.draft)
            assertEquals(outgoing.content, unknown.composer.retainedInputs.single().content)
            assertTrue(unknown.composer.retainedInputs.single().outcomeUnknown)
            assertNull(unknown.pendingInput)
        }
    }

    private val older = TranscriptOutlineEntry("anchor", "older")
    private val newest = TranscriptOutlineEntry("latest", "native")
    private val messages = listOf(older, newest).associate { row ->
        row.messageId to DeliveredMessage(
            1uL, true, row.messageId, MessageRole.USER, null, listOf(DeliveredBlock.Text("same prompt")),
        )
    }

    @Test
    fun usesConfirmedNativeIdEvenWhenOlderRowsHaveIdenticalText() {
        val accepted = outgoing.copy(submittedMessageId = "receipt-id", acknowledged = true)
        val confirmations = listOf(MessageIdentityConfirmation("receipt-id", newest.messageId))
        assertFalse(accepted.hasEcho(listOf(older), confirmations, messages))
        assertTrue(accepted.hasEcho(listOf(older, newest), confirmations, messages))
    }

    @Test
    fun continuedHistoryMayReplaceTheAnchorButMustHaveExactlyOneAdditionalUserMessage() {
        val migrated = older.copy(id = "new-anchor")
        val accepted = outgoing.copy(acknowledged = true, previousUserCount = 1)
        assertFalse(accepted.hasEcho(listOf(migrated), emptyList(), messages))
        assertTrue(accepted.hasEcho(listOf(migrated, newest), emptyList(), messages))
        assertFalse(accepted.hasEcho(listOf(migrated, newest, newest.copy(id = "extra")), emptyList(), messages))
        assertFalse(accepted.copy(content = ComposerInputContent("another", emptyList()))
            .hasEcho(listOf(migrated, newest), emptyList(), messages))
        val waiting = accepted.copy(submittedMessageId = "receipt")
        assertTrue(waiting.hasEcho(listOf(migrated, newest), emptyList(), messages))
        assertFalse(waiting.hasEcho(listOf(older, newest), emptyList(), messages))
        assertFalse(waiting.hasEcho(listOf(migrated, newest), listOf(MessageIdentityConfirmation("receipt", "other")), messages))
    }

    @Test
    fun fallbackMatchesTheNextRowAfterThePreSendAnchor() {
        assertFalse(outgoing.hasEcho(listOf(older), emptyList(), messages))
        assertFalse(outgoing.hasEcho(listOf(newest), emptyList(), messages))
        assertTrue(outgoing.hasEcho(listOf(older, newest), emptyList(), messages))
    }
}
