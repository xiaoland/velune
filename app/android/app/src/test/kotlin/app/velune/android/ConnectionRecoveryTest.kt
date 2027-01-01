package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.application.FailureClass
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ConnectionRecoveryTest {
    @Test
    fun aTransientReadIsRetriedOnce() = runBlocking {
        val gap = transport("unavailable", FailureClass.UNAVAILABLE)
        var attempts = 0
        val received = retryTransientRead {
            attempts++
            if (attempts == 1) throw gap
            "snapshot"
        }
        assertEquals("snapshot", received)
        assertEquals(2, attempts)

        attempts = 0
        val result = runCatching {
            retryTransientRead {
                attempts++
                if (attempts == 1) throw gap
                throw transport("timeout", FailureClass.UNAVAILABLE)
            }
        }
        assertEquals("timeout", (result.exceptionOrNull() as? BindingException.Diagnostic)?.code)
        assertEquals(2, attempts)
    }

    @Test
    fun closedConnectionDoesNotClaimThatThePeerDisabledControl() = runBlocking {
        val closed = transport("closed", FailureClass.CLOSED)
        assertTrue(closed.isInterruptedRead())
        assertEquals(null, remoteAccessBlock(closed))
        assertTrue(remoteAccessBlock("ingress_disabled") != null)
        var attempts = 0
        val result = retryTransientRead {
            if (++attempts == 1) throw closed
            "reconnected"
        }
        assertEquals("reconnected", result)
        assertEquals(2, attempts)
    }

    @Test
    fun interventionAndUncertainResultsAreNotRetried() = runBlocking {
        val timeout = transport("timeout", FailureClass.UNAVAILABLE)
        val restart = transport("server_restarted", FailureClass.UNAVAILABLE)
        val errors = listOf(
            transport("ingress_disabled", FailureClass.UNAVAILABLE),
            transport("closed", FailureClass.OUTCOME_UNKNOWN),
            transport("unavailable", FailureClass.OUTCOME_UNKNOWN),
            transport("unauthorized", FailureClass.UNAVAILABLE),
            transport("capacity", FailureClass.BUSY),
            timeout,
            restart,
            transport("application_wire_mismatch", FailureClass.UNSUPPORTED),
            bindingFailureFixture("fixture", "result_unavailable", "remote_request", FailureClass.OUTCOME_UNKNOWN),
        )
        for (error in errors) {
            var attempts = 0
            val result = runCatching {
                retryTransientRead { attempts++; throw error }
            }
            val reported = result.exceptionOrNull() as? BindingException.Diagnostic
            assertEquals(error.code, reported?.code)
            assertEquals(error.failureClass, reported?.failureClass)
            assertEquals(1, attempts)
        }
        assertTrue(timeout.isInterruptedRead())
        assertFalse(restart.isInterruptedRead())
    }

    @Test
    fun applicationWireMismatchKeepsBothVersionsInTheStatus() {
        val detail = "对端 wire 29，本机 wire 30。请用同一 develop 构建两端。"
        val code = "application_wire_mismatch"
        val error = bindingFailureFixture(detail, code, "remote", FailureClass.UNSUPPORTED)
        val expected = L10n.diagnostic(detail)
        assertEquals(expected, remoteAccessBlock(code, detail)?.label)
        assertEquals(expected, remoteAccessBlock(error)?.label)
    }

    @Test
    fun aPendingHistoryReadIsSeparateFromTransportAndOtherApplicationFailures() = runBlocking {
        val pending = bindingFailureFixture(
            "普通等待提示", "history_read_pending", "application", FailureClass.BUSY,
        )
        assertTrue(pending.isHistoryReadPending())
        assertFalse(pending.isInterruptedRead())
        val unrelated = bindingFailureFixture(
            "会话历史正在读取，请稍后重试", "application_failed", "application", FailureClass.UNAVAILABLE,
        )
        assertFalse(unrelated.isHistoryReadPending())
        var attempts = 0
        retryTransientRead {
            attempts++
            if (attempts == 1) throw pending
        }
        assertEquals(2, attempts)
    }

    @Test
    fun businessFailuresWithTransportCodesDoNotTriggerRecovery() {
        val diagnostic = bindingFailureFixture("fixture", "unavailable", "history", FailureClass.UNAVAILABLE)
        val request = bindingFailureFixture("fixture", "timeout", "execution", FailureClass.OUTCOME_UNKNOWN)
        for (error in listOf(diagnostic, request)) {
            assertEquals(null, error.remoteCode)
            assertFalse(error.isInterruptedRead())
        }
    }

    @Test
    fun interruptedConnectionUsesTheDeviceIndicatorUntilAnAccessProblemNeedsAction() {
        val reconnecting = DeviceStatus("正在重新连接", Tone.Neutral)
        val waiting = conversationConnection(null, false, true, null)
        assertEquals(ConversationDeviceIndicator.COMPUTER, waiting.indicator)
        assertTrue(waiting.interrupted)
        assertEquals(null, waiting.terminal)
        val active = conversationConnection(null, false, true, reconnecting)
        assertEquals(ConversationDeviceIndicator.RECONNECTING, active.indicator)
        assertEquals(null, active.terminal)
        val retry = conversationConnection(null, false, true, DeviceStatus("暂时无法连接设备", Tone.Attention))
        assertEquals(ConversationDeviceIndicator.RETRY, retry.indicator)
        assertTrue(retry.interrupted)
        assertEquals(null, retry.terminal)

        val offline = conversationConnection(null, true, true, reconnecting)
        assertEquals(ConversationDeviceIndicator.OFFLINE, offline.indicator)
        assertTrue(offline.inputUnavailable)
        assertEquals(null, offline.terminal)

        for (problem in listOf("此设备已停用", "设备未获授权或授权已撤销", "对端已关闭远程控制，请在该设备的设备设置中打开后重试")) {
            val terminal = DeviceStatus(problem, Tone.Negative)
            val blocked = conversationConnection(terminal, true, true, reconnecting)
            assertEquals(terminal, blocked.terminal)
            assertEquals(ConversationDeviceIndicator.COMPUTER, blocked.indicator)
            assertFalse(blocked.inputUnavailable)
            assertTrue(blocked.interrupted)
        }
        assertFalse(conversationConnection(null, false, false, null).interrupted)
    }

    private fun transport(code: String, failureClass: FailureClass) =
        bindingFailureFixture("fixture", code, "remote", failureClass)
}
