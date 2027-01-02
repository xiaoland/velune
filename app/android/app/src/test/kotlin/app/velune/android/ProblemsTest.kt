package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.application.FailureClass
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.RecoveryAction
import app.velune.bindings.application.RequestId
import app.velune.bindings.application.UserFacing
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
        fun problem(source: String, userFacing: UserFacing) = diagnosticProblem(
            source, null,
            bindingFailureFixture("detail", "unavailable", "", FailureClass.UNAVAILABLE, userFacing = userFacing),
        )
        val core = problem("bindings.list_agent_runtimes", copy)
        assertEquals("读取可用代理", core.headline())
        assertEquals(null, core.context())
        assertEquals(FailureClass.UNAVAILABLE, core.failureClass)
        assertEquals(copy.explanation, core.explanation)
        assertEquals("Codex", problem("Codex", copy).context())
        assertEquals("操作失败", diagnosticProblem("remote.query_request", null, IllegalStateException("detail")).headline())
        assertEquals("本地诊断存储", diagnosticProblem("本地诊断存储", null, IllegalStateException("detail")).headline())
    }

    @Test
    fun copiedReportRetainsCorrelationWithoutRevealingLocalErrorDetail() {
        val location = ProblemLocation("executor-42", "harness:conversation-42")
        val problem = diagnosticProblem(
            NativeOperation.COMPOSER_SAVE.wireName, location,
            bindingFailureFixture("private-code-and-draft", "application_failed", "apply", FailureClass.STALE,
                operationId = "operation-42", requestId = RequestId("incarnation", "client", 1uL)),
        )
        val report = problemReport(location, problem, "Velune test")
        assertEquals("private-code-and-draft\n请求 ID incarnation/client/1", problem.detail)
        assertEquals(location.conversationId, problem.conversationId)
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
