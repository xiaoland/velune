package app.velune.android

import app.velune.bindings.application.ConfigurationSnapshot
import app.velune.bindings.application.FailureClass
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.UserFacing
import app.velune.bindings.telemetry.ProblemEvent
import app.velune.bindings.telemetry.ProblemRecord
import app.velune.bindings.telemetry.ProblemSnapshot
import app.velune.bindings.telemetry.ProblemStatus
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ProblemJournalTest {
    // These snapshots are core responses, including the lifecycle metadata. The
    // client must install them verbatim instead of reducing them a second time.
    private class Journal : ProblemJournal {
        private val counter = AtomicLong()
        @Volatile var response = ProblemSnapshot(0uL, emptyList())
        @Volatile var blockRead = false
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val events = mutableListOf<ProblemEvent>()
        override fun begin() = counter.incrementAndGet().toULong()
        override fun read(): ProblemSnapshot {
            val captured = response
            if (blockRead) {
                entered.countDown()
                check(release.await(10, TimeUnit.SECONDS))
            }
            return captured
        }
        override fun apply(event: ProblemEvent): ProblemSnapshot {
            events.add(event)
            return response
        }
        override fun reconcile(peer: String, device: String, attempt: ULong, snapshot: ConfigurationSnapshot, time: Long) =
            error("Unexpected reconciliation")
    }

    @Test
    fun operationOwnerAndCommittedSnapshotSurviveInterleavedReadAndRestart() = runBlocking {
        val journal = Journal()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        try {
            val store = AndroidProblems(scope) { "Test device" }
            store.attach(journal)
            store.snapshot.first { it != null }
            val location = ProblemLocation("peer", "conversation")
            val initial = checkNotNull(store.begin("read", "读取会话", location, "retry"))
            val retry = checkNotNull(store.retry(initial))
            val independent = checkNotNull(store.begin("read", "读取会话", location))
            assertEquals(initial.activity.id, retry.activity.id)
            assertTrue(retry.attempt > initial.attempt)
            assertNotEquals(retry.activity.id, independent.activity.id)
            val failure = bindingFailureFixture("detail", "timeout", "read", FailureClass.UNAVAILABLE)
            val event = initial.failed(failure, 10)
            val copy = checkNotNull(event.userFacing)
            val row = ProblemRecord("core-id", event.activity, event.attempt, event.failure, copy, 10, 10, 1uL, ProblemStatus.OPEN, null, null)
            journal.response = ProblemSnapshot(1uL, listOf(row))
            store.submit(event)
            store.submit(initial.failed(failure, 20))
            assertEquals(initial.attempt, (journal.events.last() as ProblemEvent.Failed).attempt)
            assertEquals(row, store.snapshot.value!!.records.single())
            journal.blockRead = true
            val oldRead = async(Dispatchers.IO) { store.refresh() }
            assertTrue(journal.entered.await(10, TimeUnit.SECONDS))
            val newer = row.copy(attempt = retry.attempt, lastOccurredAtUnixMs = 30, occurrences = 2uL)
            journal.response = ProblemSnapshot(2uL, listOf(newer))
            store.submit(retry.failed(failure, 30))
            journal.release.countDown()
            oldRead.await()
            assertEquals(newer, store.snapshot.value!!.records.single())
            val recovered = newer.copy(status = ProblemStatus.RECOVERED, endedAtUnixMs = 40)
            journal.response = ProblemSnapshot(3uL, listOf(recovered))
            store.submit(retry.recovered(40))
            assertEquals(recovered, store.snapshot.value!!.records.single())
            journal.response = ProblemSnapshot(4uL, emptyList())
            store.dismiss(recovered)
            store.submit(event)
            assertTrue(store.snapshot.value!!.records.isEmpty())
            journal.blockRead = false
            val restarted = AndroidProblems(scope)
            restarted.attach(journal)
            assertEquals(journal.response, restarted.snapshot.first { it != null })
            val next = checkNotNull(restarted.begin("read", "读取会话", location, "retry"))
            assertTrue(next.attempt > retry.attempt)
            assertEquals(initial.activity.id, next.activity.id)
        } finally {
            journal.release.countDown()
            scope.cancel()
        }
    }
}
