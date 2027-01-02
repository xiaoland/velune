package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.application.FailureClass
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.RecoveryAction
import app.velune.bindings.application.UserFacing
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
        assertTrue(remoteAccessBlock("ingress_disabled", "对端已关闭远程控制") != null)
        var attempts = 0
        val result = retryTransientRead {
            if (++attempts == 1) throw closed
            "reconnected"
        }
        assertEquals("reconnected", result)
        assertEquals(2, attempts)
    }

    @Test
    fun transientReadsRetryOnceWhileInterventionAndUncertainResultsAreNotRetried() = runBlocking {
        for (code in listOf("timeout", "server_restarted")) {
            val transient = transport(code, FailureClass.UNAVAILABLE, recovery = listOf(RecoveryAction.Reconnect))
            var attempts = 0
            val result = runCatching {
                retryTransientRead { attempts++; throw transient }
            }
            assertEquals(code, (result.exceptionOrNull() as? BindingException.Diagnostic)?.code)
            assertEquals(code, 1, attempts)
            assertEquals(code, code == "timeout", transient.isInterruptedRead())
        }
        val errors = listOf(
            transport("ingress_disabled", FailureClass.NEEDS_AUTH),
            transport("closed", FailureClass.OUTCOME_UNKNOWN, recovery = listOf(RecoveryAction.Reconnect)),
            transport("unavailable", FailureClass.OUTCOME_UNKNOWN, recovery = listOf(RecoveryAction.Reconnect)),
            transport("unauthorized", FailureClass.NEEDS_AUTH),
            transport("capacity", FailureClass.BUSY),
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
    }

    @Test
    fun applicationFailuresDoNotBecomeRemoteAccessBlocks() {
        for (failureClass in listOf(FailureClass.NEEDS_AUTH, FailureClass.UNSUPPORTED)) {
            val error = bindingFailureFixture("提供商未登录", "provider_auth_required", "application", failureClass)
            assertEquals(null, remoteAccessBlock(error))
        }
    }

    @Test
    fun remoteAccessBlocksKeepTheCoreExplanation() {
        for ((code, detail) in listOf(
            "unauthorized" to "设备未获授权或授权已撤销",
            "peer_mismatch" to "对端身份与预期设备不符，可能存在地址冲突或中间人干扰",
            "ingress_disabled" to "对端已关闭远程控制，请在该设备的设备设置中打开后重试",
        )) {
            val error = bindingFailureFixture(detail, code, "remote", FailureClass.NEEDS_AUTH)
            assertEquals(code, L10n.diagnostic(detail), remoteAccessBlock(error)?.label)
        }
    }

    @Test
    fun applicationWireMismatchKeepsBothVersionsInTheStatus() {
        val detail = "对端 wire 29，本机 wire 30。请用同一 develop 构建两端。"
        val error = bindingFailureFixture(detail, "application_wire_mismatch", "remote", FailureClass.UNSUPPORTED)
        val expected = L10n.diagnostic(detail)
        assertEquals(expected, remoteAccessBlock("application_wire_mismatch", detail)?.label)
        assertEquals(expected, remoteAccessBlock(error)?.label)
    }

    @Test
    fun aPendingHistoryReadIsSeparateFromTransportAndOtherApplicationFailures() = runBlocking {
        val pending = bindingFailureFixture(
            "普通等待提示", "history_read_pending", "application", FailureClass.BUSY,
            userFacing = UserFacing(
                LocalizedText("读取会话", emptyList()),
                LocalizedText("测试说明", emptyList()),
                listOf(RecoveryAction.Retry),
            ),
        )
        assertTrue(pending.isHistoryReadPending())
        assertFalse(pending.isInterruptedRead())
        val unrelated = bindingFailureFixture(
            "会话历史正在读取，请稍后重试", "application_failed", "application", FailureClass.BUSY,
        )
        val retryableButNotPending = bindingFailureFixture(
            "其他应用读取失败", "application_failed", "application", FailureClass.BUSY,
            userFacing = UserFacing(
                LocalizedText("读取", emptyList()),
                LocalizedText("测试说明", emptyList()),
                listOf(RecoveryAction.Retry),
            ),
        )
        assertFalse(unrelated.isHistoryReadPending())
        assertFalse(retryableButNotPending.isHistoryReadPending())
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
        val retryableApplicationFailure = bindingFailureFixture(
            "fixture", "unavailable", "application", FailureClass.UNAVAILABLE,
            userFacing = UserFacing(
                LocalizedText("读取", emptyList()),
                LocalizedText("测试说明", emptyList()),
                listOf(RecoveryAction.Retry),
            ),
        )
        for (error in listOf(diagnostic, request, retryableApplicationFailure)) {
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
        assertTrue(offline.canDefer)
        assertEquals(null, offline.terminal)

        for (problem in listOf("此设备已停用", "设备未获授权或授权已撤销", "对端已关闭远程控制，请在该设备的设备设置中打开后重试")) {
            val terminal = DeviceStatus(problem, Tone.Negative)
            val blocked = conversationConnection(terminal, true, true, reconnecting)
            assertEquals(terminal, blocked.terminal)
            assertEquals(ConversationDeviceIndicator.COMPUTER, blocked.indicator)
            assertFalse(blocked.canDefer)
            assertTrue(blocked.interrupted)
        }
        assertFalse(conversationConnection(null, false, false, null).interrupted)
    }

    private fun transport(
        code: String,
        failureClass: FailureClass,
        recovery: List<RecoveryAction>? = null,
    ): BindingException.Diagnostic {
        val actions = recovery ?: when (failureClass) {
            FailureClass.UNAVAILABLE, FailureClass.CLOSED -> listOf(RecoveryAction.Reconnect)
            else -> emptyList()
        }
        return bindingFailureFixture(
            "fixture", code, "remote", failureClass,
            userFacing = UserFacing(
                LocalizedText("读取", emptyList()),
                LocalizedText("测试说明", emptyList()),
                actions,
            ),
        )
    }
}
