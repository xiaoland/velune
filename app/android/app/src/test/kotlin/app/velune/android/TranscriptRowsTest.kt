package app.velune.android

import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.TranscriptItem
import app.velune.bindings.conversation.TranscriptTurn
import app.velune.bindings.conversation.TranscriptSegment
import app.velune.bindings.conversation.TranscriptBlockRange
import app.velune.bindings.conversation.TurnOutcome
import app.velune.bindings.conversation.TurnSettings
import app.velune.bindings.conversation.TurnUsage
import org.junit.Assert.assertEquals
import org.junit.Test

class TranscriptRowsTest {
    private val work = TranscriptEntry.Work(
        "work:1", listOf(message("step-1"), message("step-2")), null, false, TurnOutcome.COMPLETED,
    )
    private val user = TranscriptEntry.Message("user:1", message("user-1").copy(role = MessageRole.USER))
    private val reply = TranscriptEntry.Message("reply:1", message("reply-1"))

    @Test
    fun keepsMessageKeysAndDisplayOrderWhenStepsAppear() {
        val entries = listOf(user, work, reply)
        assertEquals(listOf(reply.key, work.key, user.key), transcriptRows(entries, emptyMap()).map { it.key })
        val expanded = transcriptRows(entries, mapOf(work.key to true))
        assertEquals(listOf(reply.key, "work:1/step/step-2", "work:1/step/step-1", work.key, user.key), expanded.map { it.key })
        assertEquals(listOf(false, true), expanded.filterIsInstance<TranscriptRow.WorkStep>().map { it.first })
    }

    @Test
    fun restoresTheSameRowAndPixelOffsetAcrossNewRowsAndLeadingIndicators() {
        val anchor = TranscriptAnchor(user.key, index = 2, offset = 37)
        val rows = transcriptRows(listOf(user, work, reply), mapOf(work.key to true))
        assertEquals(6 to 37, anchor.resolve(rows, leadingOffset = 2))
        assertEquals(0 to 0, anchor.resolve(emptyList(), leadingOffset = 0))
        assertEquals(1 to 0, anchor.resolve(rows.take(2), leadingOffset = 0))
    }

    @Test
    fun changingTheTailOfAnIdleReplyPreservesTheParagraphBeingRead() {
        val rows = transcriptRows(listOf(user, work, reply), emptyMap())
        // The answer grows below the viewport. Its heading stays in place.
        fun position(height: Int) = TranscriptReadingPosition().resolve(
            listOf(VisibleTranscriptRow(reply.key, 820 - height, height), VisibleTranscriptRow(work.key, 820, 110)),
            0, 930, rows, leading = 1,
        )
        assertEquals(2 to -820, position(1000))
        assertEquals(position(1000), position(1196))
    }

    @Test
    fun alternatingShortAndLongAnswersCannotWalkAwayFromTheChosenParagraph() {
        val position = TranscriptReadingPosition()
        val previous = reply.copy(key = "previous")
        val next = reply.copy(key = "next")
        val rows = transcriptRows(listOf(previous, user, reply, next), emptyMap())
        fun locate(key: String, offset: Int) = position.resolve(
            listOf(VisibleTranscriptRow(key, offset, 5200)), 0, 1400, rows, 0,
        )
        val chosen = locate(reply.key, -3350)
        assertEquals(2 to -1850, chosen)
        repeat(4) {
            // Reflow leaves only a neighbouring answer visible for a moment.
            assertEquals(chosen, locate(next.key, -3900))
            assertEquals(chosen, locate(reply.key, -3350))
        }
        position.reset()
        assertEquals(1 to -1300, locate(next.key, -3900))
    }

    @Test
    fun replacingVisibleWorkUsesTheSurvivingMessageAndNeverAnUnrelatedIndex() {
        val visible = listOf(VisibleTranscriptRow(work.key, -120, 1000), VisibleTranscriptRow(user.key, 880, 210))
        val next = transcriptRows(listOf(user, reply), emptyMap())
        assertEquals(1 to -880, TranscriptReadingPosition().resolve(visible, 0, 1080, next, 0))
        assertEquals(null, TranscriptReadingPosition().resolve(visible, 0, 1080, next.take(1), 0))
        assertEquals(1 to -1590, TranscriptReadingPosition().resolve(
            listOf(VisibleTranscriptRow(reply.key, -810, 2400)), 0, 1080, next, 0,
        ))
    }

    @Test
    fun answeredWorkRetainsItsOpenOrClosedReadingState() {
        val running = work.copy(running = true, outcome = null)
        val answered = work.copy(replyMessageId = reply.message.id)
        val open = ConversationReadingState()
        open.preserveAnsweredWork(listOf(running), listOf(answered, reply))
        assertEquals(true, open.expandedWork[work.key])
        val closed = ConversationReadingState()
        closed.expandedWork[work.key] = false
        closed.preserveAnsweredWork(listOf(running), listOf(answered, reply))
        assertEquals(false, closed.expandedWork[work.key])
    }

    @Test
    fun cancelledWorkOpensByDefaultAndCanStillBeCollapsed() {
        val entries = listOf(user, work.copy(outcome = TurnOutcome.CANCELLED))
        assertEquals(2, transcriptRows(entries, emptyMap()).filterIsInstance<TranscriptRow.WorkStep>().size)
        assertEquals(listOf(work.key, user.key), transcriptRows(entries, mapOf(work.key to false)).map { it.key })
    }

    @Test
    fun projectsEachTurnsDetailsOnceIncludingPlainReplies() {
        val emptyUsage = TurnUsage(null, null, null, null, null, null, null, null, emptyList())
        fun segment(id: String, members: List<String>, reply: String) =
            TranscriptSegment(id, members, emptyList(), emptyList(), null, TranscriptBlockRange(reply, reply, 0u, 1u), false, true)
        val toolTurn = TranscriptTurn("one", "user-one", listOf(segment("one", listOf("step-one"), "reply-one")), 1_000uL,
            false, false, TurnOutcome.COMPLETED, TurnSettings(model = "first-model"), emptyUsage.copy(outputTokens = 80uL))
        val plainTurn = toolTurn.copy(id = "two", userMessageId = "user-two", segments = listOf(segment("two", emptyList(), "reply-two")),
            settings = TurnSettings(model = "second-model"), usage = emptyUsage.copy(reasoningTokens = 0uL))
        val unrecorded = plainTurn.copy(id = "three", userMessageId = "user-three", segments = listOf(segment("three", emptyList(), "reply-three")),
            outcome = null, settings = null, usage = null, durationMs = null)
        val items = listOf(
            TranscriptItem.Message("user-one", "user-one"),
            TranscriptItem.Work("one", "one"),
            TranscriptItem.Message("reply-one", "reply-one"),
            TranscriptItem.Message("user-two", "user-two"),
            TranscriptItem.Message("reply-two", "reply-two"),
            TranscriptItem.Message("user-three", "user-three"),
            TranscriptItem.Message("reply-three", "reply-three"),
        )

        val entries = transcriptEntries(items, listOf(toolTurn, plainTurn, unrecorded)) { id ->
            if (id.startsWith("user-")) message(id).copy(role = MessageRole.USER) else message(id)
        }
        assertEquals(listOf("user-one", "work:one", "reply-one", "user-two", "work:two", "reply-two", "user-three", "work:three", "reply-three"),
            entries.map { it.key })
        val rows = transcriptRows(entries, emptyMap())
        val plain = rows.filterIsInstance<TranscriptRow.Message>().single { it.key == "reply-two" }
        assertEquals("second-model", plain.execution)
        assertEquals("work:two", plain.detailsKey)
        assertEquals(0uL, (entries.single { it.key == plain.detailsKey } as TranscriptEntry.Work).usage?.reasoningTokens)
        val unmeasuredReply = rows.filterIsInstance<TranscriptRow.Message>().single { it.key == "reply-three" }
        assertEquals("work:three", unmeasuredReply.detailsKey)
        assertEquals("work:three", outlineTurns(entries).last().detailsKey)
        assertEquals(null, (entries.single { it.key == unmeasuredReply.detailsKey } as TranscriptEntry.Work).usage)
        val header = rows.filterIsInstance<TranscriptRow.WorkHeader>().single()
        assertEquals("first-model", header.value.settings?.model)
        assertEquals(80uL, header.value.usage?.outputTokens)
    }

    @Test
    fun repeatedPlainExecutionUsesTheOutlineUntilModelOrEffortChanges() {
        val first = work.copy(members = emptyList(), settings = TurnSettings(model = "Sonnet", effort = "low"), replyMessageId = reply.message.id)
        val secondUser = user.copy(key = "user:2")
        val secondReply = TranscriptEntry.Message("reply:2", message("reply-2"))
        val second = first.copy(key = "work:2", durationMs = 900uL, replyMessageId = secondReply.message.id)
        val thirdUser = user.copy(key = "user:3")
        val thirdReply = TranscriptEntry.Message("reply:3", message("reply-3"))
        val third = second.copy(key = "work:3", settings = TurnSettings(model = "Sonnet", effort = "high"), replyMessageId = thirdReply.message.id)
        val runningUser = user.copy(key = "user:4")
        val running = third.copy(key = "work:4", running = true, settings = TurnSettings(model = "Opus", effort = "high"))
        val entries = listOf(user, first, reply, secondUser, second, secondReply, thirdUser, third, thirdReply, runningUser, running)
        val rows = transcriptRows(entries, emptyMap())
        assertEquals(emptyList<TranscriptRow.WorkHeader>(), rows.filterIsInstance<TranscriptRow.WorkHeader>())
        assertEquals(listOf("Sonnet high", null, "Sonnet low"),
            rows.filterIsInstance<TranscriptRow.Message>().filter { it.value.isAssistantReply }.map { it.execution })
        assertEquals(listOf(first.key, second.key, third.key, running.key), outlineTurns(entries).map { it.detailsKey })
    }

    @Test
    fun clientPromptHasItsOwnTimeAndDetailsInTheOutline() {
        val client = TranscriptEntry.Message("client:2", message("notes").copy(
            role = MessageRole.CLIENT, timestampUnixMs = 1_777_777_000_000L,
        ))
        val turns = outlineTurns(listOf(user, client, work.copy(settings = TurnSettings(model = "Sonnet"))))
        assertEquals(listOf(
            OutlineTurn(user.key, "user-1", null),
            OutlineTurn(client.key, "notes", 1_777_777_000_000L, work.key),
        ), turns)
    }

    private fun message(id: String) = DeliveredMessage(
        1uL, true, id, MessageRole.ASSISTANT, null, listOf(DeliveredBlock.Text(id)),
    )
}
