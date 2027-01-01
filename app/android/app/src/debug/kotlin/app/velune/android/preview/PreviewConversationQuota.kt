package app.velune.android.preview

import app.velune.bindings.application.ComposerQuotaCredits
import app.velune.bindings.application.ComposerQuotaEntry
import app.velune.bindings.application.ConversationUsage
import app.velune.bindings.application.ProviderAccountCredits
import app.velune.bindings.application.QuotaBalanceObservation
import app.velune.bindings.application.QuotaFreshness
import app.velune.bindings.application.QuotaLimit
import app.velune.bindings.application.QuotaObservation
import app.velune.bindings.application.QuotaOrigin
import app.velune.bindings.application.QuotaWindowObservation
import app.velune.bindings.conversation.RateLimit

internal enum class QuotaPreview { FRESH, STALE, FAILED, ACCEPTANCE, EMPTY;
    fun read(refresh: Boolean): List<ComposerQuotaEntry> {
        if (this == EMPTY) return emptyList()
        if (this == ACCEPTANCE && refresh) error("合成刷新失败")
        val stale = this == STALE && !refresh
        val failed = this == FAILED
        val now = System.currentTimeMillis()
        val hour = 3_600_000L
        val observed = if (stale) now - hour else now
        val reset = now + 2 * hour
        val account = ComposerQuotaEntry(
            "sample-account", "Claude Code", QuotaOrigin.RUNTIME_LOGIN,
            QuotaObservation(
                freshness = when {
                    failed -> QuotaFreshness.UNKNOWN
                    stale -> QuotaFreshness.STALE
                    else -> QuotaFreshness.FRESH
                },
                windows = if (failed) emptyList() else listOf(
                    QuotaWindowObservation("window:18000", null, if (this == ACCEPTANCE) 26.0 else if (refresh) 40.0 else 38.0, reset, 5 * hour, observed, observed + 600_000L, null),
                    QuotaWindowObservation("window:604800", null, 72.0, now + 24 * hour, 168 * hour, observed, observed + 600_000L, null),
                ) + if (this != ACCEPTANCE) emptyList() else listOf(
                    QuotaWindowObservation("window:3600", null, 89.0, now + 600_000L, hour, observed, observed + 600_000L, null),
                    QuotaWindowObservation("window:7200", null, 90.0, now + 1_800_000L, 2 * hour, observed, observed + 600_000L, null),
                    QuotaWindowObservation("window:10800", null, 85.0, now + 3_600_000L, 3 * hour, observed, observed + 600_000L, null),
                    QuotaWindowObservation("window:14400", null, 100.0, reset, 4 * hour, observed, observed + 600_000L, null),
                ),
                balances = if (failed) emptyList() else listOf(QuotaBalanceObservation("balance", 18.5, "USD", observed)),
                available = if (failed) null else true, refreshing = false,
                problem = if (failed) "请先登录 Claude Code。" else null,
            ),
            limits = if (failed) emptyList() else if (this == ACCEPTANCE) listOf(QuotaLimit("window:10800", 85u))
                     else listOf(QuotaLimit("window:18000", 90u)),
            credits = if (failed) null else ComposerQuotaCredits(ProviderAccountCredits(true, false, "32.50"), stale, false, false),
        )
        if (this != ACCEPTANCE) return listOf(account)
        return listOf(account, account.copy(
            id = "sample-provider", name = "合成托管账户", origin = QuotaOrigin.PROVIDER,
            observation = account.observation.copy(windows = listOf(
                QuotaWindowObservation("window:86400", null, 62.0, reset, 24 * hour, observed, observed + 600_000L, null),
            ), balances = emptyList()), limits = emptyList(), credits = null,
        ))
    }
}

internal fun previewQuotaConversation(preview: QuotaPreview): PreviewConversation {
    val state = PreviewFixtures.completedConversation()
    return PreviewConversation(
        PreviewFixtures.macPeer,
        state.copy(usage = ConversationUsage(
            contextTokens = 49_152uL,
            contextWindow = 196_608uL,
            rateLimits = listOf(RateLimit(300uL, if (preview == QuotaPreview.ACCEPTANCE) 100u else 38u, System.currentTimeMillis() + 7_200_000L)),
        )),
        quotaPreview = preview,
    )
}
