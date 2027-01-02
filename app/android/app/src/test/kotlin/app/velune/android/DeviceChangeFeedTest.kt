package app.velune.android

import app.velune.bindings.application.ChangeNotice
import app.velune.bindings.application.ConversationChange
import app.velune.bindings.application.ConversationObservation
import app.velune.bindings.application.Failure
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.ConversationWatch
import app.velune.bindings.application.DataCursor
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.SnapshotUpdate
import app.velune.bindings.application.TranscriptCursor
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DeviceChangeFeedTest {
    @Test
    fun disconnectedDirectoryCannotPublishAnOlderPageAsConnected() = runBlocking {
        withTimeout(5_000L) {
            val notices = Channel<DeviceChanges>(Channel.UNLIMITED)
            val pages = Channel<Unit>(Channel.UNLIMITED)
            val finish = Channel<Unit>()
            val events = Channel<String>(Channel.UNLIMITED)
            val observer = launch {
                notices.receiveAsFlow().followSessionList(
                    onDisconnect = { events.trySend("offline") },
                    readPage = {
                        pages.send(Unit)
                        try {
                            finish.receive()
                            events.send("online")
                        } finally {
                            events.trySend("ended")
                        }
                    },
                    readIndex = { true },
                    readActivity = {},
                )
            }
            try {
                notices.send(DeviceChanges(ChangeFeedMode.PUSH, connection = 1L, list = 11uL))
                pages.receive()
                notices.send(DeviceChanges(ChangeFeedMode.DISCONNECTED, connection = 1L))
                val offline = withTimeoutOrNull(1_000L) { setOf(events.receive(), events.receive()) }
                assertEquals(setOf("offline", "ended"), offline)
                notices.send(DeviceChanges(ChangeFeedMode.PUSH, connection = 2L, list = 11uL))
                pages.receive()
                finish.send(Unit)
                assertEquals("online", events.receive())
            } finally {
                observer.cancelAndJoin()
            }
        }
    }

    @Test
    fun changedPageAndReconnectNeverReuseTheCursorOfAnOlderDirectory() = runBlocking {
        withTimeout(5_000L) {
            val notices = Channel<DeviceChanges>(Channel.UNLIMITED)
            val pages = Channel<SessionListVersion>(Channel.UNLIMITED)
            val observer = launch {
                notices.receiveAsFlow().followSessionList(
                    onDisconnect = {},
                    readPage = { pages.send(it) },
                    readIndex = { false },
                    readActivity = {},
                )
            }
            try {
                val initial = DeviceChanges(ChangeFeedMode.PUSH, connection = 1L, list = 11uL)
                notices.send(initial)
                assertEquals(SessionListVersion(1L, 11uL), pages.receive())
                notices.send(initial)
                notices.send(initial.copy(list = 12uL))
                assertEquals(SessionListVersion(1L, 12uL), pages.receive())
                notices.send(initial.copy(connection = 2L, list = 12uL))
                assertEquals(SessionListVersion(2L, 12uL), pages.receive())
            } finally {
                observer.cancelAndJoin()
            }
        }
    }

    @Test
    fun incomingApprovalIsVisibleWhileAnotherSourceStillHoldsTheDirectory() = runBlocking {
        withTimeout(5_000L) {
            val notices = Channel<DeviceChanges>(Channel.UNLIMITED)
            val pageStarted = CompletableDeferred<Unit>()
            val pageDone = CompletableDeferred<Unit>()
            val indexed = CompletableDeferred<Unit>()
            val activity = Channel<Boolean>(Channel.UNLIMITED)
            var waiting = false
            val observer = launch {
                notices.receiveAsFlow().followSessionList(
                    onDisconnect = {},
                    readPage = {
                        pageStarted.complete(Unit)
                        pageDone.await()
                    },
                    readIndex = {
                        pageDone.await()
                        indexed.complete(Unit)
                        true
                    },
                    readActivity = { activity.send(waiting) },
                )
            }
            try {
                notices.send(DeviceChanges(ChangeFeedMode.PUSH, connection = 1L, list = 11uL))
                pageStarted.await()
                assertEquals(false, activity.receive())
                waiting = true
                notices.send(DeviceChanges(ChangeFeedMode.PUSH, connection = 1L, list = 12uL))
                assertEquals(true, withTimeoutOrNull(1_000L) { activity.receive() })
                pageDone.complete(Unit)
                indexed.await()
            } finally {
                observer.cancelAndJoin()
            }
        }
    }

    @Test
    fun firstVisibleTranscriptDoesNotWaitBehindAParkedListOrAcceptItsLateReply() = runBlocking {
        withTimeout(5_000L) {
            coroutineScope {
                val watch = ConversationWatch("runtime", "thread", TranscriptCursor(8uL, 1uL))
                val opening = MutableStateFlow<ConversationWatch?>(null)
                val held = CompletableDeferred<Unit>()
                val release = CompletableDeferred<Unit>()
                val drained = CompletableDeferred<Unit>()
                val entries = Channel<Pair<ULong?, List<ConversationWatch>>>(Channel.UNLIMITED)
                val replies = Channel<ChangeNotice>()
                val events = Channel<DeviceChanges>(Channel.UNLIMITED)
                val feed = DeviceChangeFeed(this, MutableStateFlow(true), MutableStateFlow(1L)) { list, _, watches, _, _ ->
                    if (list == 11uL && watches.isEmpty()) {
                        held.complete(Unit)
                        // 原生调用已经在途，协程取消后仍可能返回。
                        withContext(NonCancellable) { release.await() }
                        drained.complete(Unit)
                        ChangeNotice(11uL, 0uL, emptyList(), emptyList())
                    } else {
                        entries.send(list to watches)
                        replies.receive()
                    }
                }
                val browser = launch { feed.observe(DeviceSubscription.Browser).collect {} }
                try {
                    assertEquals(0uL, entries.receive().first)
                    replies.send(ChangeNotice(11uL, 0uL, emptyList(), emptyList()))
                    held.await()
                    val reader = launch {
                        feed.observe(DeviceSubscription.Conversation(opening)).collect { events.send(it) }
                    }
                    events.receiveAsFlow().first { it.list == 11uL }
                    opening.value = watch
                    val request = withTimeoutOrNull(1_000L) { entries.receive() }
                    assertEquals(11uL to listOf(watch), request)
                    val update = ConversationChange("runtime", "thread", watch.since, SnapshotUpdate.Absent)
                    replies.send(ChangeNotice(12uL, 4uL, listOf(update), emptyList()))
                    val delivered = events.receiveAsFlow().first { it.list == 12uL }
                    assertEquals(SnapshotUpdate.Absent, delivered.transcripts[watch]?.update)
                    assertEquals(12uL, entries.receive().first)
                    release.complete(Unit)
                    drained.await()
                    assertNull(withTimeoutOrNull(100L) { events.receiveAsFlow().first { it.list == 11uL } })
                    reader.cancelAndJoin()
                } finally {
                    release.complete(Unit)
                    browser.cancelAndJoin()
                    coroutineContext[kotlinx.coroutines.Job]!!.children.forEach { it.cancel() }
                }
            }
        }
    }

    @Test
    fun backgroundDoesNotStartAnotherBusinessWaitAndForegroundKeepsTheCursor() = runBlocking {
        withTimeout(5_000L) {
            coroutineScope {
                val foreground = MutableStateFlow<Long?>(1L)
                val cursors = Channel<ULong?>(Channel.UNLIMITED)
                val replies = Channel<ChangeNotice>()
                val feed = DeviceChangeFeed(this, MutableStateFlow(true), foreground) { list, _, _, _, _ ->
                    cursors.send(list)
                    replies.receive()
                }
                val browser = launch { feed.observe(DeviceSubscription.Browser).collect { } }
                assertEquals(0uL, cursors.receive())
                foreground.value = null
                replies.send(ChangeNotice(11uL, 0uL, emptyList(), emptyList()))
                assertNull(withTimeoutOrNull(100L) { cursors.receive() })
                foreground.value = 1L
                assertEquals(11uL, cursors.receive())
                browser.cancelAndJoin()
                coroutineContext[kotlinx.coroutines.Job]!!.children.forEach { it.cancel() }
            }
        }
    }

    @Test
    fun reopeningEndpointRequestsAFreshDirectoryEvenWhenTheHostRevisionIsUnchanged() = runBlocking {
        withTimeout(5_000L) {
            coroutineScope {
                val endpoint = MutableStateFlow<Long?>(1L)
                val cursors = Channel<ULong?>(Channel.UNLIMITED)
                val replies = Channel<ChangeNotice>()
                val feed = DeviceChangeFeed(this, MutableStateFlow(true), endpoint) { list, _, _, _, _ ->
                    cursors.send(list)
                    replies.receive()
                }
                val changes = Channel<DeviceChanges>(Channel.UNLIMITED)
                val browser = launch { feed.observe(DeviceSubscription.Browser).collect { changes.send(it) } }
                try {
                    assertEquals(0uL, cursors.receive())
                    val reply = ChangeNotice(11uL, 0uL, emptyList(), emptyList())
                    replies.send(reply)
                    val first = changes.receiveAsFlow().first { it.list == 11uL }
                    assertEquals(11uL, cursors.receive())
                    endpoint.value = null
                    replies.send(reply)
                    assertNull(withTimeoutOrNull(100L) { cursors.receive() })
                    endpoint.value = 2L
                    assertEquals(0uL, cursors.receive())
                    replies.send(reply)
                    val resumed = changes.receiveAsFlow().first { it.list == 11uL }
                    assertEquals(first.connection + 1, resumed.connection)
                } finally {
                    browser.cancelAndJoin()
                    coroutineContext[kotlinx.coroutines.Job]!!.children.forEach { it.cancel() }
                }
            }
        }
    }

    @Test
    fun observationFailureIsAcknowledgedWithoutChangingComposerOrClearingTheRetainedTranscript() = runBlocking {
        withTimeout(5_000L) {
            coroutineScope {
                val original = ConversationWatch("runtime", "conversation", TranscriptCursor(12uL, 9uL))
                val watch = MutableStateFlow<ConversationWatch?>(original)
                data class Pending(val watches: List<ConversationWatch>, val composer: ULong?) {
                    val reply = Channel<ChangeNotice>(1)
                }
                val waits = Channel<Pending>(Channel.UNLIMITED)
                val feed = DeviceChangeFeed(this, MutableStateFlow(true), MutableStateFlow(1L)) { _, composer, watches, _, _ ->
                    val pending = Pending(watches, composer)
                    waits.send(pending)
                    pending.reply.receive()
                }
                val observations = Channel<ConversationObservation>(Channel.UNLIMITED)
                var transcript = TranscriptState()
                var composerReads = 0
                var lastComposer: ULong? = null
                val observer = launch {
                    feed.observe(DeviceSubscription.Conversation(watch)).collect { change ->
                        if (change.mode != ChangeFeedMode.PUSH) return@collect
                        if (lastComposer != change.composer) {
                            composerReads++
                            lastComposer = change.composer
                        }
                        val expected = watch.value
                        val observation = expected?.let { change.transcripts[it]?.observation }
                        if (observation != null && observation.cursor != transcript.observationCursor) {
                            transcript = transcript.withObservation(observation)
                            observations.send(observation)
                            watch.value = expected?.copy(observationCursor = observation.cursor)
                        }
                        transcript = transcript.readSucceeded()
                    }
                }
                val initial = waits.receive()
                assertEquals(listOf(original), initial.watches)
                val failure = Failure("timeout", "timeout", "history_source_validation", null, FailureClass.UNAVAILABLE)
                val failed = ConversationObservation(17uL, failure)
                initial.reply.send(ChangeNotice(3uL, 4uL, listOf(
                    ConversationChange("runtime", "conversation", original.since, SnapshotUpdate.Unchanged, failed),
                ), emptyList()))
                assertEquals(failed, observations.receive())
                repeat(4) {
                    val idle = waits.receive()
                    assertEquals(4uL, idle.composer)
                    assertEquals(listOf(original.copy(observationCursor = 17uL)), idle.watches)
                    idle.reply.send(ChangeNotice(3uL, 4uL, emptyList(), emptyList()))
                }
                val recovery = waits.receive()
                assertEquals(1, composerReads)
                assertNull(observations.tryReceive().getOrNull())
                assertEquals(17uL, transcript.observationCursor)
                org.junit.Assert.assertNotNull(transcript.observationFailure)
                val recovered = ConversationObservation(18uL, null)
                recovery.reply.send(ChangeNotice(3uL, 4uL, listOf(
                    ConversationChange("runtime", "conversation", original.since, SnapshotUpdate.Unchanged, recovered),
                ), emptyList()))
                assertEquals(recovered, observations.receive())
                assertNull(transcript.observationFailure)
                assertEquals(1, composerReads)
                observer.cancelAndJoin()
                coroutineContext[kotlinx.coroutines.Job]!!.children.forEach { it.cancel() }
            }
        }
    }

    @Test
    fun listComposerTranscriptAndTopicsShareOneWait() = runBlocking {
        withTimeout(5_000L) {
            coroutineScope {
                data class Pending(
                    val list: ULong?,
                    val composer: ULong?,
                    val watches: List<ConversationWatch>,
                    val topics: List<DataCursor>,
                    val reply: Channel<ChangeNotice> = Channel(1),
                )
                val waits = Channel<Pending>(Channel.UNLIMITED)
                val feed = DeviceChangeFeed(this, MutableStateFlow(true), MutableStateFlow(1L)) { list, composer, watches, topics, _ ->
                    val pending = Pending(list, composer, watches, topics)
                    waits.send(pending)
                    pending.reply.receive()
                }
                val transcript = ConversationWatch("runtime", "conversation", TranscriptCursor(12uL, 9uL))
                val otherCursor = transcript.copy(since = TranscriptCursor(12uL, 11uL))
                val changes = Channel<DeviceChanges>(Channel.UNLIMITED)
                val browser = launch { feed.observe(DeviceSubscription.Browser).collect { } }
                val first = waits.receive()
                val conversation = launch {
                    feed.observe(DeviceSubscription.Conversation(MutableStateFlow(transcript)))
                        .collect { changes.send(it) }
                }
                val newerWindow = launch {
                    feed.observe(DeviceSubscription.Conversation(MutableStateFlow(otherCursor))).collect { }
                }
                val data = launch { feed.observe(DeviceSubscription.Data(setOf(DataTopic.BACKGROUND_TASKS))).collect { } }
                changes.receive()
                assertNull(waits.tryReceive().getOrNull())
                first.reply.send(ChangeNotice(11uL, 10uL, emptyList(), emptyList()))
                val combined = waits.receive()
                assertEquals(11uL, combined.list)
                assertEquals(0uL, combined.composer)
                assertEquals(setOf(transcript, otherCursor), combined.watches.toSet())
                assertEquals(listOf(DataCursor(DataTopic.BACKGROUND_TASKS, 0uL)), combined.topics)
                combined.reply.send(ChangeNotice(12uL, 10uL,
                    listOf(ConversationChange("runtime", "conversation", transcript.since, SnapshotUpdate.Absent)),
                    listOf(DataCursor(DataTopic.BACKGROUND_TASKS, 7uL))))
                val update = changes.receiveAsFlow().first { it.list == 12uL }
                assertEquals(SnapshotUpdate.Absent, update.transcripts[transcript]?.update)
                assertNull(update.transcripts[otherCursor])
                assertEquals(7uL, update.topics[DataTopic.BACKGROUND_TASKS])
                data.cancelAndJoin()
                browser.cancelAndJoin()
                conversation.cancelAndJoin()
                newerWindow.cancelAndJoin()
                coroutineContext[kotlinx.coroutines.Job]!!.children.forEach { it.cancel() }
            }
        }
    }
}
