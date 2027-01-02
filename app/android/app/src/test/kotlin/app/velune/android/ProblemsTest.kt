package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.application.FailureClass
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.RecoveryAction
import app.velune.bindings.application.RequestId
import app.velune.bindings.application.UserFacing
import app.velune.bindings.telemetry.ProblemActivity
import app.velune.bindings.telemetry.ProblemRecord
import app.velune.bindings.telemetry.ProblemStatus
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ProblemsTest {
    @Test
    fun retryIsOnlyAvailableForListReads() {
        for (key in listOf("history:agent", "executable:agent", "configuration-list")) {
            assertEquals(listOf(ProblemRecoveryButton.ReloadList), problemRecoveryButtons(listOf(RecoveryAction.Retry), key, true))
        }
        for (key in listOf(null, "conversation:one", "configuration-write")) {
            assertEquals(emptyList<ProblemRecoveryButton>(), problemRecoveryButtons(listOf(RecoveryAction.Retry), key, true))
        }
    }

    @Test
    fun refreshAndRetryShareOneButton() {
        val recovery = listOf(RecoveryAction.Refresh, RecoveryAction.Retry, RecoveryAction.Refresh)
        assertEquals(listOf(ProblemRecoveryButton.ReloadList), problemRecoveryButtons(recovery, "history:agent", true))
        assertEquals(listOf(ProblemRecoveryButton.Refresh), problemRecoveryButtons(recovery, "conversation:one", true))
    }

    @Test
    fun conversationActionsAreDeduplicatedWithoutDroppingOtherConversations() {
        val recovery = listOf(RecoveryAction.StopWork("one"), RecoveryAction.ViewConversation("one"), RecoveryAction.ViewConversation("two"))
        assertEquals(
            listOf(ProblemRecoveryButton.Conversation("one"), ProblemRecoveryButton.Conversation("two")),
            problemRecoveryButtons(recovery, null, true),
        )
        assertTrue(problemRecoveryButtons(recovery, null, false).isEmpty())
    }

    @Test
    fun unavailableSettingsAndCopyActionsHaveNoButtons() {
        val recovery = listOf(RecoveryAction.CopyDiagnostics, RecoveryAction.OpenSettings("missing"), RecoveryAction.SignIn("missing"))
        assertTrue(problemRecoveryButtons(recovery, "executable:agent", true, mapOf("agent" to true)).isEmpty())
    }

    @Test
    fun settingsOpenTheTargetAndRedetectWhenSupported() {
        val recovery = listOf(RecoveryAction.OpenSettings("agent"), RecoveryAction.OpenSettings("other"), RecoveryAction.SignIn("agent"))
        assertEquals(
            listOf(ProblemRecoveryButton.Settings("agent", true), ProblemRecoveryButton.Settings("other", false)),
            problemRecoveryButtons(recovery, null, true, mapOf("agent" to true, "other" to false)),
        )
    }

    @Test
    fun headlineComesFromCoreCopyAndKeepsTheCallersContext() {
        val copy = UserFacing(
            LocalizedText("读取可用代理", emptyList()),
            LocalizedText("暂时无法连接设备或外部服务。请稍后重试。", emptyList()),
            listOf(RecoveryAction.Retry),
        )
        val attempt = ProblemAttempt(ProblemActivity("activity", LocalizedText("读取配置", emptyList()), "Codex · device", null, "device"), 1uL)
        val event = attempt.failed(bindingFailureFixture("detail", "unavailable", "", FailureClass.UNAVAILABLE, userFacing = copy), 10)
        val core = ProblemRecord("record", event.activity, event.attempt, event.failure, copy, 10, 10, 1uL, ProblemStatus.OPEN, null, null)
        assertEquals("读取可用代理", core.headline())
        assertEquals("Codex · device", core.context())
        assertEquals(FailureClass.UNAVAILABLE, core.failure.failureClass)
        assertEquals(copy.explanation, core.userFacing.explanation)
    }

    @Test
    fun copiedReportRetainsCorrelationWithoutRevealingLocalErrorDetail() {
        val location = ProblemLocation("executor-42", "harness:conversation-42")
        val attempt = ProblemAttempt(ProblemActivity("activity", LocalizedText("保存草稿", emptyList()), "device · conversation", location.conversationId, location.peer), 1uL)
        val event = attempt.failed(bindingFailureFixture("private-code-and-draft", "application_failed", "apply", FailureClass.STALE,
            operationId = "operation-42", requestId = RequestId("incarnation", "client", 1uL)), 10)
        val problem = ProblemRecord("record", event.activity, event.attempt, event.failure, checkNotNull(event.userFacing), 10, 10, 1uL, ProblemStatus.OPEN, null, event.operationId)
        val report = problemReport(location, problem, "Velune test")
        assertEquals("private-code-and-draft\n请求 ID incarnation/client/1", problem.failure.message)
        assertEquals(location.conversationId, problem.activity.conversationId)
        assertTrue("执行端 ID executor-42" in report)
        assertTrue("Velune 会话 ID harness:conversation-42" in report)
        assertTrue("操作 ID operation-42" in report)
        assertTrue("代码 application_failed" in report)
        assertFalse("private-code-and-draft" in report)
    }
}

internal fun bindingFailureFixture(
    detail: String,
    code: String,
    phase: String,
    failureClass: FailureClass,
    operationId: String = "",
    requestId: RequestId? = null,
    userFacing: UserFacing = UserFacing(LocalizedText("操作", emptyList()), LocalizedText("测试说明", emptyList()), emptyList()),
) = BindingException.Diagnostic(detail, code, phase, operationId, requestId, failureClass, userFacing)
