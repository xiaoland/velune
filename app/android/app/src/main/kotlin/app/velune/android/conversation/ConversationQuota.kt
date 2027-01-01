package app.velune.android

import app.velune.bindings.application.ComposerQuotaContext
import app.velune.bindings.application.ComposerQuotaEntry
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.QuotaBalanceObservation
import app.velune.bindings.application.QuotaFreshness
import app.velune.bindings.application.QuotaOrigin
import app.velune.bindings.application.QuotaGroupDisplay
import app.velune.bindings.application.UsageDisplay
import app.velune.bindings.quotaBalanceName
import app.velune.bindings.quotaCreditsText
import app.velune.bindings.quotaOriginLabel
import app.velune.bindings.quotaStatusDisplay
import app.velune.bindings.conversation.ModelSelection
import kotlinx.coroutines.flow.Flow
import java.text.NumberFormat

internal data class ConversationQuotaKey(
    val peer: String,
    val runtimeId: String,
    val model: ModelSelection?,
    val conversationId: String,
) {
    fun context() = ComposerQuotaContext(runtimeId, model, conversationId)
}

internal fun conversationQuotaKey(peer: String, state: ConversationState, listing: DeviceListing): ConversationQuotaKey? {
    val conversation = state.conversation ?: return null
    val execution = state.execution
    val next = execution.nextTurn
    val runtime = next?.runtimeId?.takeIf(String::isNotBlank)
        ?: execution.selectedRuntimeId.takeIf(String::isNotBlank) ?: conversation.runtimeId
    val model = if (next == null) execution.selection else next.model
    val kind = next?.runtimeType ?: listing.runtimes.firstOrNull { it.id == runtime }?.typeId
    val nativeQuota = listing.runtimeTypes.any { it.id == kind && it.nativeAccountQuota }
    return if (model is ModelSelection.Managed || nativeQuota) ConversationQuotaKey(peer, runtime, model, conversation.id)
    else null
}

internal data class ConversationQuotaSource(
    val key: ConversationQuotaKey,
    val changes: Flow<Map<DataTopic, ULong>>,
    val read: suspend (Boolean) -> List<ComposerQuotaEntry>,
)

internal data class ConversationQuotaResult(
    val entries: List<ComposerQuotaEntry>? = null,
    val failure: String? = null,
)

internal data class QuotaLine(val label: String, val value: String, val detail: String? = null)

internal fun ComposerQuotaEntry.showsAccountQuota(): Boolean = origin != QuotaOrigin.CONVERSATION_RECORD &&
    (observation.freshness != QuotaFreshness.UNSUPPORTED || credits != null ||
        observation.windows.isNotEmpty() || observation.balances.isNotEmpty())

internal data class ComposerQuotaStatus(
    val source: String,
    val inline: String?,
    val detail: String,
)

internal fun ComposerQuotaEntry.quotaStatus(isLastReading: Boolean = false): ComposerQuotaStatus {
    val source = L10n.text(quotaOriginLabel(origin))
    val problem = observation.problem?.takeIf(String::isNotBlank)?.let(L10n::diagnostic)
    val status = quotaStatusDisplay(observation, problem, isLastReading)
    return ComposerQuotaStatus(
        source = source,
        inline = if (origin == QuotaOrigin.CONVERSATION_RECORD) null else status.inline?.let(::quotaTime),
        detail = L10n.text("{0}，{1}", source, quotaTime(status.detail)),
    )
}

internal fun ComposerQuotaEntry.quotaLines(isLastReading: Boolean = false): List<QuotaLine> = buildList {
    observation.balances.filter { it.amount.isFinite() }.forEach { balance ->
        add(QuotaLine(L10n.text(quotaBalanceName(balance.id, balance.unit)), balance.formattedAmount()))
    }
    credits?.let { add(QuotaLine(L10n.text("credits 余额"), L10n.text(quotaCreditsText(it, isLastReading)))) }
}

private fun QuotaBalanceObservation.formattedAmount(): String {
    val amountFormat = NumberFormat.getNumberInstance().apply { maximumFractionDigits = 6 }
    return "$unit ${amountFormat.format(amount)}".trim()
}

/** The core's reading of this account's windows; a last reading never counts as current. */
internal fun ComposerQuotaEntry.quotaGroup(isLastReading: Boolean, display: UsageDisplay): QuotaGroupDisplay = quotaGroup(
    observation.windows, limits,
    if (isLastReading || observation.problem != null) QuotaFreshness.STALE else observation.freshness,
    origin == QuotaOrigin.CONVERSATION_RECORD, display,
)
