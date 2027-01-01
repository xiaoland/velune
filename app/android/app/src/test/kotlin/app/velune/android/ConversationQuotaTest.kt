package app.velune.android

import app.velune.bindings.application.ComposerQuotaCredits
import app.velune.bindings.application.ComposerQuotaEntry
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.ProviderAccountCredits
import app.velune.bindings.application.QuotaBalanceObservation
import app.velune.bindings.application.QuotaFreshness
import app.velune.bindings.application.QuotaLimit
import app.velune.bindings.application.QuotaObservation
import app.velune.bindings.application.QuotaOrigin
import app.velune.bindings.application.QuotaWindowObservation
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle
import app.velune.bindings.conversation.ModelSelection
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ConversationQuotaTest {
    @Test
    fun confirmedEmptyQuotaKeepsTheSectionAndHasItsOwnExplanation() {
        val connection = ConversationConnection()
        val loading = ConversationQuotaView(ConversationQuotaResult(), true, refresh = {})
        val failed = ConversationQuotaView(ConversationQuotaResult(failure = "测试读取失败"), false, refresh = {})
        val empty = ConversationQuotaView(ConversationQuotaResult(entries = emptyList()), false, refresh = {})
        assertEquals(L10n.text("正在读取额度…"), loading.status(connection))
        assertEquals("测试读取失败", failed.status(connection))
        assertEquals(L10n.text("执行端未提供此目标的账户与额度。"), empty.status(connection))
    }

    @Test
    fun quotaCacheCannotReuseAnObservationAcrossDeviceRuntimeModelOrConversation() {
        val summary = ConversationSummary(id = "history", title = ConversationTitle.Native("会话"), updatedAtUnixMs = 0,
            createdAtUnixMs = 0, runtimeId = "original", cwd = "/work",
            canRename = false, canDelete = false, parentConversationId = null, nativeReadState = null)
        val execution = TurnExecutionState(
            selectedRuntimeId = "selected",
            explicitTurnChoice = TurnChoice(model = ModelSelection.Managed("provider/model")),
        )
        val state = ConversationState(conversation = summary, execution = execution)
        val key = checkNotNull(conversationQuotaKey("mac", state, DeviceListing()))
        assertEquals("selected", key.context().runtimeId)
        assertEquals("history", key.context().conversationId)
        assertEquals(ModelSelection.Managed("provider/model"), key.context().selection)
        assertNotEquals(key, conversationQuotaKey("other-mac", state, DeviceListing()))
        assertNotEquals(key, conversationQuotaKey("mac", state.copy(execution = execution.copy(selectedRuntimeId = "other")), DeviceListing()))
        val differentModel = execution.copy(explicitTurnChoice = TurnChoice(model = ModelSelection.Managed("other/model")))
        assertNotEquals(key, conversationQuotaKey("mac", state.copy(execution = differentModel), DeviceListing()))
        assertNotEquals(key, conversationQuotaKey("mac", state.copy(conversation = summary.copy(id = "other")), DeviceListing()))
        assertNull(conversationQuotaKey("mac", state.copy(execution = TurnExecutionState()), DeviceListing()))
        val resolved = NextTurn(
            runtimeId = "selected", runtimeType = null, choice = TurnChoice(), hasCurrent = true,
            models = emptyList(), model = ModelSelection.Managed("provider/current"), modelName = "Current",
            chosenModelUnavailable = false, canStart = true, efforts = emptyList(), permissionModes = emptyList(),
            permissionMode = null, currentPermissionMode = null,
        )
        val inherited = execution.copy(nextTurn = resolved, explicitTurnChoice = null)
        assertEquals(resolved.model, conversationQuotaKey("mac", state.copy(execution = inherited), DeviceListing())?.model)
    }

    @Test
    fun expiredQuotaAndLoginFailuresCannotLookLikeFreshZeroBalances() {
        val window = QuotaWindowObservation("window:18000", null, 28.0, 10_000L, 18_000_000L, 500L, 1_000L, null)
        val observation = QuotaObservation(
            QuotaFreshness.FRESH, listOf(window), listOf(QuotaBalanceObservation("balance", 18.5, "USD", 500L)),
            true, false, null,
        )
        val entry = ComposerQuotaEntry("account", "Claude Code", QuotaOrigin.RUNTIME_LOGIN, observation,
            listOf(QuotaLimit(window.id, 90u)), ComposerQuotaCredits(ProviderAccountCredits(true, false, "32.50"), true, false, false))

        val login = observation.copy(freshness = QuotaFreshness.UNKNOWN, problem = "请先登录", windows = emptyList(), balances = emptyList())
        val problem = entry.copy(observation = login, credits = null)
        assertTrue(problem.showsAccountQuota())
        assertFalse(problem.copy(observation = login.copy(freshness = QuotaFreshness.UNSUPPORTED)).showsAccountQuota())
    }

}
