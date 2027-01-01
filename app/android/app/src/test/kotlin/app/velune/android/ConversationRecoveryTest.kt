package app.velune.android

import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.FailureNotice
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.QueuePause
import app.velune.bindings.conversation.QueuedMessage
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.RuntimeFailureKind
import app.velune.bindings.conversation.RuntimeRetry
import app.velune.bindings.conversation.TranscriptLive
import app.velune.bindings.conversation.TurnOutcome
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.assertFalse
import org.junit.Test

class ConversationRecoveryTest {
    private val waiting = RuntimeRetry.Waiting(2u, 5u, 1000)
    private fun error(retry: RuntimeRetry?) = DeliveredBlock.RuntimeFailure(RuntimeFailureKind.SERVER_OVERLOADED, "繁忙", retry)
    private fun controls(retry: RuntimeRetry?, id: String? = "message", active: Boolean = false) =
        TurnControls(failureNotice = FailureNotice("occurrence", id, RuntimeFailureKind.SERVER_OVERLOADED,
            "繁忙".takeIf { id != null }, retry, active))

    private fun work(retry: RuntimeRetry?, outcome: TurnOutcome? = TurnOutcome.FAILED) = TranscriptEntry.Work(
        "turn", listOf(DeliveredMessage(1uL, true, "message", MessageRole.ASSISTANT, 100, listOf(error(retry)))),
        durationMs = null, running = outcome == null, outcome = outcome,
    )

    @Test
    fun externallyRunningWorkStillShowsWhatIsHappeningAfterTheLastToolCompletes() {
        val tool = DeliveredBlock.Tool(null, "读取文件", app.velune.bindings.conversation.ToolState.COMPLETED, null, null)
        val message = DeliveredMessage(1uL, true, "tool", MessageRole.ASSISTANT, 100, listOf(tool))
        val entry = work(null, null).copy(members = listOf(message), live = TranscriptLive.Awaiting)
        val state = ConversationState(runState = RunState.ELSEWHERE, transcript = TranscriptState(entries = listOf(entry)))
        assertEquals(L10n.text("正在处理"), state.workStatus(null))
        assertEquals(L10n.text("正在处理"), state.copy(runState = RunState.RUNNING).workStatus(null))
        assertNull(state.copy(runState = RunState.IDLE).workStatus(null))
        // The latest timeline entry carries "in progress" itself, so no separate row appears.
        val onStep = state.copy(transcript = TranscriptState(entries = listOf(entry.copy(live = TranscriptLive.Step("step")))))
        assertNull(onStep.workStatus(null))
        val runningTools = state.copy(transcript = TranscriptState(entries = listOf(entry.copy(live = TranscriptLive.ToolCalls))))
        assertEquals(L10n.text("等待工具调用结束"), runningTools.workStatus(null))

        assertNull(state.copy(transcript = TranscriptState(entries = listOf(entry.copy(live = null)))).workStatus(null))
        val recovery = state.copy(controls = controls(waiting, active = true), transcript = TranscriptState(entries = listOf(work(waiting, null))))
        assertNull(recovery.workStatus(conversationRunNotice(recovery)))
    }

    @Test
    fun queuePauseStaysVisibleIndependentlyOfTurnRecovery() {
        val state = ConversationState(
            runState = RunState.FAILED,
            transcript = TranscriptState(entries = listOf(work(waiting))),
            controls = controls(waiting, active = true),
            queue = SendQueueState(
                messages = listOf(QueuedMessage("queued", text = "检查", attachments = emptyList())),
                pause = QueuePause.TURN_FAILED,
            ),
        )
        assertEquals(ConversationRunNotice.Recovering("turn", RuntimeFailureKind.SERVER_OVERLOADED, waiting, listOf(RecoveryRecord(100, error(waiting)))), conversationRunNotice(state))
        assertEquals(ConversationRunNotice.Failed("turn", error(RuntimeRetry.Exhausted(5u))),
            conversationRunNotice(state.copy(
                transcript = state.transcript.copy(entries = listOf(work(RuntimeRetry.Exhausted(5u)))),
                controls = controls(RuntimeRetry.Exhausted(5u)),
            )))
        val paused = state.copy(
            runState = RunState.IDLE,
            controls = TurnControls(),
            transcript = state.transcript.copy(entries = listOf(work(RuntimeRetry.Cancelled))),
        )
        assertNull(conversationRunNotice(paused))
        assertNull(conversationRunNotice(state.copy(controls = TurnControls())))
        assertEquals(QueuePause.TURN_FAILED.statusText, paused.queueRecoveryMessage)
        val noDetails = state.copy(controls = controls(null, id = null), transcript = state.transcript.copy(entries = emptyList()))
        assertEquals("上一轮执行失败。", noDetails.notices().turnFailure)
        assertNull(noDetails.queuePreviewNotice)
        assertEquals(QueuePause.TURN_FAILED.statusText, noDetails.copy(controls = TurnControls()).queuePreviewNotice)
        assertEquals(QueuePause.TURN_FAILED.statusText, noDetails.queueRecoveryMessage)
        val noQueue = noDetails.copy(queue = noDetails.queue.copy(messages = emptyList(), pause = null))
        assertEquals("上一轮执行失败。", noQueue.notices().turnFailure)
        assertNull(noQueue.notices().turnRow)
        assertTrue(noQueue.notices().hasContent)
    }

    @Test
    fun runtimeFailureIsKeptBesideItsTurnAndSendErrorsFallBackToTheLatestRow() {
        val message = TranscriptEntry.Message(
            "latest-reply", DeliveredMessage(2uL, true, "latest-reply", MessageRole.ASSISTANT, 200, emptyList()),
        )
        val state = ConversationState(
            runState = RunState.FAILED,
            transcript = TranscriptState(entries = listOf(work(null), message)),
            controls = controls(null),
            failure = "同步失败",
            composer = ComposerState(failure = "同步失败"),
        )
        // A reply without an explicit turn association does not claim an earlier work group's failure.
        val rows = listOf(TranscriptRow.Message(message), TranscriptRow.WorkHeader(work(null), false))
        val notices = state.transcriptNotices(rows, ConversationConnection(), conversationRunNotice(state), false, false)
        assertEquals("turn", notices.turnRow)
        assertEquals("latest-reply", notices.latestRow)
        assertEquals(listOf("同步失败"), notices.otherFailures)
        assertEquals("繁忙", notices.turnFailure)
        val duplicate = state.copy(failure = "繁忙", composer = state.composer.copy(failure = "繁忙")).notices()
        assertEquals("繁忙", duplicate.turnFailure)
        assertTrue(duplicate.otherFailures.isEmpty())

        val edit = state.copy(transcript = state.transcript.copy(failure = "读取失败"))
        assertEquals(listOf("读取失败", "同步失败"), edit.notices(editing = true).otherFailures)
        val finding = state.notices(finding = true)
        assertNull(finding.turnFailure)
        assertEquals(listOf("同步失败"), finding.otherFailures)
    }

    @Test
    fun recoveryAndGuestDisconnectionBelongToTheTranscript() {
        val state = ConversationState(
            transcript = TranscriptState(entries = listOf(work(waiting, null))),
            controls = controls(waiting, active = true).copy(guestConnectionLost = true),
            runState = RunState.RUNNING,
        )
        val connected = state.notices()
        assertEquals("turn", connected.turnRow)
        assertEquals(conversationRunNotice(state), connected.recovery)
        assertTrue(connected.guestDisconnected)
        assertFalse(state.notices(connection = ConversationConnection(interrupted = true)).guestDisconnected)
        assertNull(state.notices(finding = true).recovery)
    }

    private fun ConversationState.notices(
        connection: ConversationConnection = ConversationConnection(),
        finding: Boolean = false,
        editing: Boolean = false,
    ) = transcriptNotices(transcriptRows(transcript.entries, emptyMap()), connection, conversationRunNotice(this), finding, editing)

    @Test
    fun finishedOrEarlierRecoveryDoesNotShowForCurrentTurn() {
        val state = ConversationState(
            runState = RunState.RUNNING,
            transcript = TranscriptState(entries = listOf(work(RuntimeRetry.Recovered, TurnOutcome.COMPLETED))),
        )
        assertNull(conversationRunNotice(state))
        val user = TranscriptEntry.Message("next", DeliveredMessage(1uL, true, "next", MessageRole.USER, 200, emptyList()))
        assertNull(conversationRunNotice(state.copy(transcript = state.transcript.copy(entries = listOf(work(waiting), user)))))
    }

    @Test
    fun onlyProjectedAttemptsAreAnnounced() {
        assertEquals("第 2 次，共 5 次", waiting.attemptLabel())
        assertEquals("第 3 次，共 5 次", RuntimeRetry.Attempted(3u, 5u).attemptLabel())
        assertNull(RuntimeRetry.Native.attemptLabel())
        assertEquals("执行端繁忙，等待第 2 次重试（共 5 次）", waiting.recoverySummary("执行端繁忙"))
        assertEquals("执行端繁忙", RuntimeRetry.Native.recoverySummary("执行端繁忙"))
    }

    @Test
    fun eachRecordKeepsItsOwnAttemptWhileTheNoticeFollowsTheLatest() {
        val first = error(RuntimeRetry.Attempted(1u, 5u))
        val second = error(waiting)
        val turn = TranscriptEntry.Work(
            "turn",
            listOf(
                DeliveredMessage(1uL, true, "first", MessageRole.SYSTEM, 100, listOf(first)),
                DeliveredMessage(2uL, true, "second", MessageRole.SYSTEM, 200, listOf(second)),
            ),
            durationMs = null, running = true, outcome = null,
        )
        val notice = conversationRunNotice(ConversationState(
            runState = RunState.RUNNING,
            transcript = TranscriptState(entries = listOf(turn)),
            controls = controls(waiting, id = "second", active = true),
        ))
        assertEquals(ConversationRunNotice.Recovering("turn", RuntimeFailureKind.SERVER_OVERLOADED, waiting, listOf(RecoveryRecord(100, first), RecoveryRecord(200, second))), notice)
        assertEquals("已发起第 1/5 次重试", RuntimeRetry.Attempted(1u, 5u).recordOutcome())
        assertEquals("重试 5 次后仍未恢复", RuntimeRetry.Exhausted(5u).recordOutcome())
    }
}
