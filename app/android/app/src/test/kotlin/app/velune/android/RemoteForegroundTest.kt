package app.velune.android

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RemoteForegroundTest {
    @Test
    fun aBrowserVisitKeepsTheEndpointUntilTheLastForwardStops() = runBlocking {
        withTimeout(5_000) {
            val visible = MutableStateFlow(true)
            val forwarding = MutableStateFlow(false)
            val events = Channel<String>(Channel.UNLIMITED)
            val owner = launch {
                runRemoteForeground(endpointActivity(visible, forwarding), graceMs = 40) {
                    events.trySend("opened")
                    try {
                        awaitCancellation()
                    } finally {
                        events.trySend("closed")
                    }
                }
            }
            try {
                assertEquals("opened", events.receive())
                forwarding.value = true
                visible.value = false
                assertNull(withTimeoutOrNull(200) { events.receive() })
                forwarding.value = false
                assertEquals("closed", events.receive())
                visible.value = true
                assertEquals("opened", events.receive())
                forwarding.value = true
                forwarding.value = false
                assertNull(withTimeoutOrNull(100) { events.receive() })
            } finally {
                owner.cancelAndJoin()
            }
        }
    }

    @Test
    fun shortBackgroundVisitsReuseEndpointAndReentryWaitsForShutdown() = runBlocking {
        withTimeout(5_000) {
            val foreground = MutableStateFlow(false)
            val events = Channel<String>(Channel.UNLIMITED)
            val releaseClose = CompletableDeferred<Unit>()
            val owner = launch {
                runRemoteForeground(foreground, graceMs = 200L) {
                    events.send("opened")
                    try {
                        awaitCancellation()
                    } finally {
                        withContext(NonCancellable) {
                            events.send("closing")
                            releaseClose.await()
                            events.send("closed")
                        }
                    }
                }
            }
            try {
                assertNull(withTimeoutOrNull(250L) { events.receive() })
                foreground.value = true
                assertEquals("opened", events.receive())
                repeat(3) {
                    foreground.value = false
                    assertNull(withTimeoutOrNull(30L) { events.receive() })
                    foreground.value = true
                    assertNull(withTimeoutOrNull(30L) { events.receive() })
                }
                foreground.value = false
                assertEquals("closing", events.receive())
                foreground.value = true
                assertNull(withTimeoutOrNull(30L) { events.receive() })
                releaseClose.complete(Unit)
                assertEquals("closed", events.receive())
                assertEquals("opened", events.receive())
            } finally {
                releaseClose.complete(Unit)
                owner.cancelAndJoin()
            }
        }
    }
}
