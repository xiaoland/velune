package app.velune.android

import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.SessionInfo
import app.velune.bindings.application.SessionInfoRow
import app.velune.bindings.application.SessionInfoSection
import app.velune.bindings.application.SessionInfoValue
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertFalse
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionInfoTest {
    private fun plain(text: String) = LocalizedText(text, emptyList())

    @Test
    fun theHostsProjectionKeepsTheExactCountAndPathOnCopy() {
        val path = "/host-only/rollout.jsonl"
        val info = SessionInfo("c1", listOf(
            SessionInfoSection("usage", plain("用量"), listOf(
                SessionInfoRow("usage.tokens", plain("累计 Token"),
                    SessionInfoValue.Localized(LocalizedText("{0}，缓存读取 {1}", listOf("56.6k", "2.2M"))), "56630"),
            )),
            SessionInfoSection("identity", plain("标识与记录"), listOf(
                SessionInfoRow("identity.path", plain("原生记录位置"), SessionInfoValue.Text("$path (12 KB)"), path),
            )),
        ))
        val sections = info.render()
        assertEquals(listOf("usage", "identity"), sections.map { it.id })
        assertEquals("56630", sections[0].rows.single().copyText)
        assertEquals(path, sections[1].rows.single().copyText)
    }

    private fun usage(tokens: String) = SessionInfo("c1", listOf(
        SessionInfoSection("usage", plain("用量"), listOf(
            SessionInfoRow("total", plain("累计 Token"), SessionInfoValue.Text(tokens), tokens),
        )),
    ))

    @Test
    fun reopenedInfoKeepsTheLastCopyValueUntilARefreshSucceeds() = runBlocking {
        withTimeout(5000L) {
            val attempts = MutableStateFlow(0)
            val initial = SessionInfoPanel(usage("109").render())
            val panels = Channel<SessionInfoPanel>(Channel.UNLIMITED)
            val job = launch {
                observeSessionInfo(emptyFlow(), attempts, {
                    if (attempts.value == 0) error("offline")
                    usage("130")
                }, initial) { panels.trySend(it) }
            }
            assertEquals(initial.copy(failed = true), panels.receive())
            attempts.value++
            assertEquals(initial, panels.receive())
            assertEquals("130", panels.receive().sections.single().rows.single().copyText)
            job.cancelAndJoin()
        }
    }

    @Test
    fun firstReadCanBeRetriedWithoutReopeningOrWaitingForAHostChange() = runBlocking {
        withTimeout(5000L) {
            val attempts = MutableStateFlow(0)
            val panels = Channel<SessionInfoPanel>(Channel.UNLIMITED)
            val observer = launch {
                observeSessionInfo(emptyFlow(), attempts, {
                    if (attempts.value == 0) error("offline")
                    usage("120")
                }) { panels.trySend(it) }
            }
            assertEquals(SessionInfoPanel(failed = true), panels.receive())
            attempts.value++
            assertEquals(SessionInfoPanel(), panels.receive())
            val recovered = panels.receive()
            assertFalse(recovered.failed)
            assertEquals("120", recovered.sections.single().rows.single().copyText)
            observer.cancelAndJoin()
        }
    }

    @Test
    fun aChangeDuringTheFirstReadIsNotLostAndAnOfflineRefreshKeepsCopyValues() = runBlocking {
        withTimeout(5000L) {
            val changes = Channel<Unit>()
            val reads = Channel<SessionInfo?>()
            val started = Channel<Unit>()
            val panels = Channel<SessionInfoPanel>(Channel.UNLIMITED)
            val observer = launch {
                observeSessionInfo(changes.receiveAsFlow(), MutableStateFlow(0), {
                    started.send(Unit)
                    reads.receive()
                }) { panels.trySend(it) }
            }
            started.receive()
            changes.send(Unit)
            reads.send(usage("110"))
            assertEquals("110", panels.receive().sections.single().rows.single().copyText)
            started.receive()
            reads.send(usage("124"))
            val latest = panels.receive()
            assertEquals("124", latest.sections.single().rows.single().copyText)
            changes.send(Unit)
            started.receive()
            reads.send(null)
            val stale = panels.receive()
            assertTrue(stale.failed)
            assertEquals(latest.sections, stale.sections)
            observer.cancelAndJoin()
        }
    }
}
