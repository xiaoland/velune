package app.velune.android

import app.velune.bindings.application.ConfigurationSnapshot
import app.velune.bindings.application.ConversationDeletionReceipt
import app.velune.bindings.application.DeletionAssociation
import app.velune.bindings.application.SegmentEffect
import app.velune.bindings.application.ConversationListing
import app.velune.bindings.application.ConversationRenameEffect
import app.velune.bindings.application.ConversationRenameReceipt
import app.velune.bindings.application.Failure
import app.velune.bindings.application.OrganizationItemStatus
import app.velune.bindings.application.OrganizationReceipt

internal fun OrganizationItemStatus.managementFailure(): Failure? = when (this) {
    is OrganizationItemStatus.Partial -> pending
    is OrganizationItemStatus.Rejected -> failure
    is OrganizationItemStatus.Unknown -> failure
    else -> null
}

internal data class ConversationManagementFeedback(val snapshot: ConfigurationSnapshot?, val issues: List<String>)

private fun ConversationListing.feedback(issues: List<String>) = when (this) {
    is ConversationListing.Refreshed -> ConversationManagementFeedback(snapshot, issues)
    is ConversationListing.Failed -> ConversationManagementFeedback(null, issues + (L10n.text("{0}：{1}", L10n.text("刷新会话列表"), "${failure.message} [${failure.phase}]")))
    ConversationListing.NotAttempted -> ConversationManagementFeedback(null, issues)
}

internal fun OrganizationReceipt.managementFeedback() = listing.feedback(items.mapNotNull { item ->
    val detail = when (val status = item.status) {
        is OrganizationItemStatus.Partial -> L10n.text("{0}：{1}", L10n.text("原生变更已生效，本地写入待完成"), "${status.pending.message} [${status.pending.phase}]")
        OrganizationItemStatus.NotAttempted -> L10n.text("此会话尚未处理")
        else -> status.managementFailure()?.message
    }
    detail?.let { L10n.text("{0}：{1}", item.conversationId, it) }
})

internal fun ConversationRenameReceipt.managementFeedback() = listing.feedback(when (val outcome = effect) {
    ConversationRenameEffect.Applied -> emptyList()
    is ConversationRenameEffect.Rejected -> listOf("${outcome.failure.message} [${outcome.failure.phase}]")
    is ConversationRenameEffect.Unknown -> listOf("${outcome.failure.message} [${outcome.failure.phase}]")
})


internal fun ConversationDeletionReceipt.managementFeedback() = listing.feedback(buildList {
    for (segment in segments) {
        val detail = when (val status = segment.status) {
            is SegmentEffect.Deleted -> null
            is SegmentEffect.Partial -> L10n.text("{0}：{1}", L10n.text("删除已获回执，目录待确认"), status.pending.message)
            is SegmentEffect.Rejected -> status.failure.message
            is SegmentEffect.Unknown -> status.failure.message
            SegmentEffect.NotAttempted -> L10n.text("此会话尚未处理")
        }
        detail?.let { add(L10n.text("{0}：{1}", segment.conversationId, it)) }
    }
    when (val result = association) {
        is DeletionAssociation.Pending -> add(L10n.text("{0}：{1}", L10n.text("保存会话关联"), result.failure.message))
        DeletionAssociation.Retained -> add(L10n.text("会话关联仍被保留"))
        else -> Unit
    }
    for (failure in cleanupFailures) add(L10n.text("{0}：{1}", L10n.text("清理已删除会话"), failure.message))
})
