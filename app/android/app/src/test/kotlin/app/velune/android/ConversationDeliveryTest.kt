package app.velune.android

import app.velune.bindings.application.ChangeNotice
import app.velune.bindings.application.ConversationChange
import app.velune.bindings.application.ConversationWatch
import app.velune.bindings.application.SnapshotUpdate
import app.velune.bindings.application.TranscriptCursor
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.cancelChildren
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ConversationDeliveryTest {
    private val fast = ConversationWatch("runtime", "fast", TranscriptCursor(1u, 1u))
    private val slow = fast.copy(conversationId = "slow")

    private class Request(val watches: List<ConversationWatch>, val waitMs: UInt) {
        val reply = CompletableDeferred<ChangeNotice>()

        fun deliver(vararg targets: ConversationWatch, revision: ULong = 5u) {
            reply.complete(ChangeNotice(revision, 3u, targets.map {
                ConversationChange(it.runtimeId, it.conversationId, it.since, SnapshotUpdate.Absent)
            }, emptyList()))
        }
    }

    private class Host(scope: CoroutineScope) {
        val endpoint = MutableStateFlow<Long?>(null)
        val requests = Channel<Request>(Channel.UNLIMITED)
        val feed = DeviceChangeFeed(scope, MutableStateFlow(true), endpoint) { _, _, watches, _, waitMs ->
            val request = Request(watches, waitMs)
            requests.send(request)
            request.reply.await()
        }
    }

    @Test
    fun laterListUpdatesReachTheBrowserWithoutOverwritingPendingText() = runBlocking {
        withTimeout(5_000) {
            coroutineScope {
                val host = Host(this)
                val ready = CompletableDeferred<Unit>()
                val release = CompletableDeferred<Unit>()
                val lists = Channel<ULong>(Channel.UNLIMITED)
                val delivered = Channel<DeviceChanges>(Channel.UNLIMITED)
                launch {
                    host.feed.observe(DeviceSubscription.Browser).collect { change ->
                        change.list?.let { lists.send(it) }
                    }
                }
                launch {
                    host.feed.observe(DeviceSubscription.Conversation(MutableStateFlow(slow))).collect { change ->
                        if (change.mode == ChangeFeedMode.CONNECTING) {
                            ready.complete(Unit)
                            release.await()
                        } else {
                            delivered.send(change)
                        }
                    }
                }
                ready.await()
                host.endpoint.value = 1L
                host.requests.receive().deliver(slow)
                assertEquals(5uL, lists.receive())
                host.requests.receive().deliver(revision = 6u)
                assertEquals(6uL, lists.receive())
                release.complete(Unit)
                val caughtUp = delivered.receive()
                assertEquals(6uL, caughtUp.list)
                assertEquals(SnapshotUpdate.Absent, caughtUp.transcripts[slow]?.update)
                coroutineContext.cancelChildren()
            }
        }
    }

    @Test
    fun closingOldWindowDoesNotCancelNewWindowWatchingTheSameCursor() = runBlocking {
        withTimeout(5_000) {
            coroutineScope {
                val host = Host(this)
                val oldReading = CompletableDeferred<Unit>()
                val shared = DeviceSubscription.Conversation(MutableStateFlow(fast))
                val old = launch {
                    host.feed.observe(shared).collect {
                        if (fast in it.transcripts) {
                            oldReading.complete(Unit)
                            awaitCancellation()
                        }
                    }
                }
                host.endpoint.value = 1L
                host.requests.receive().deliver(fast)
                oldReading.await()
                val pending = host.requests.receive()
                assertTrue(pending.watches.isEmpty())
                val received = Channel<DeviceChanges>(Channel.UNLIMITED)
                val replacement = launch { host.feed.observe(shared).collect { received.send(it) } }
                assertTrue(received.receive().transcripts.isEmpty())
                old.cancelAndJoin()
                pending.deliver()
                val resumed = host.requests.receive()
                assertEquals(listOf(fast), resumed.watches)
                resumed.deliver(fast)
                assertEquals(SnapshotUpdate.Absent, received.receive().transcripts[fast]?.update)
                replacement.cancelAndJoin()
                coroutineContext.cancelChildren()
            }
        }
    }

    @Test
    fun slowWindowCannotDelayAnotherConversationAndRejoinsWithItsOwnCursor() = runBlocking {
        withTimeout(5_000) {
            coroutineScope {
                val host = Host(this)
                val release = CompletableDeferred<Unit>()
                val caughtUp = CompletableDeferred<Unit>()
                val ready = Channel<Unit>(Channel.UNLIMITED)
                val received = Channel<ConversationWatch>(Channel.UNLIMITED)
                fun observe(initial: ConversationWatch) = launch {
                    val watch = MutableStateFlow<ConversationWatch?>(initial)
                    host.feed.observe(DeviceSubscription.Conversation(watch)).collect { change ->
                        if (change.mode == ChangeFeedMode.CONNECTING) ready.send(Unit)
                        val current = checkNotNull(watch.value)
                        if (current in change.transcripts) {
                            received.send(current)
                            if (current == slow) release.await()
                            watch.value = current.copy(since = current.since.copy(sequence = current.since.sequence + 1u))
                            if (current == slow) caughtUp.complete(Unit)
                        }
                    }
                }
                val a = observe(fast)
                val b = observe(slow)
                repeat(2) { ready.receive() }
                host.endpoint.value = 1L
                val first = host.requests.receive()
                assertEquals(setOf(fast, slow), first.watches.toSet())
                first.deliver(fast, slow)
                assertEquals(setOf(fast, slow), setOf(received.receive(), received.receive()))
                val next = host.requests.receive()
                val fastAgain = fast.copy(since = TranscriptCursor(1u, 2u))
                assertEquals(listOf(fastAgain), next.watches)
                assertTrue(next.waitMs < first.waitMs)
                next.deliver(fastAgain)
                assertEquals(fastAgain, received.receive())
                val last = host.requests.receive()
                assertFalse(slow in last.watches)
                release.complete(Unit)
                caughtUp.await()
                last.deliver()
                val recovered = host.requests.receive()
                assertEquals(first.waitMs, recovered.waitMs)
                assertEquals(
                    setOf(fast.copy(since = TranscriptCursor(1u, 3u)), slow.copy(since = TranscriptCursor(1u, 2u))),
                    recovered.watches.toSet(),
                )
                a.cancelAndJoin()
                b.cancelAndJoin()
                coroutineContext.cancelChildren()
            }
        }
    }
}
