package app.velune.android

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.conversation.RuntimeFailureKind
import app.velune.bindings.conversation.RuntimeRetry

internal data class RecoveryRecord(val time: Long?, val error: DeliveredBlock.RuntimeFailure)

internal sealed interface ConversationRunNotice {
    data class Recovering(val turnKey: String?, val failure: RuntimeFailureKind, val retry: RuntimeRetry, val records: List<RecoveryRecord>) : ConversationRunNotice
    data class Failed(val turnKey: String?, val error: DeliveredBlock.RuntimeFailure?) : ConversationRunNotice
}

internal fun conversationRunNotice(state: ConversationState): ConversationRunNotice? {
    val notice = state.controls.failureNotice ?: return null
    val work = state.transcript.entries.asSequence().filterIsInstance<TranscriptEntry.Work>()
        .firstOrNull { group -> group.members.any { it.id == notice.messageId } }
    val error = notice.detail?.let { DeliveredBlock.RuntimeFailure(notice.failure, it, notice.retry) }
    val retry = notice.retry
    if (notice.active && retry != null) {
        val records = work?.members.orEmpty().flatMap { message ->
            message.blocks.filterIsInstance<DeliveredBlock.RuntimeFailure>()
                .map { RecoveryRecord(message.timestampUnixMs, it) }
        }
        return ConversationRunNotice.Recovering(work?.key, notice.failure, retry,
            records.ifEmpty { listOfNotNull(error?.let { RecoveryRecord(null, it) }) })
    }
    return ConversationRunNotice.Failed(work?.key, error)

}

internal data class TranscriptNotices(
    val turnRow: String?,
    val latestRow: String?,
    val recovery: ConversationRunNotice.Recovering?,
    val turnFailure: String?,
    val otherFailures: List<String>,
    val guestDisconnected: Boolean,
) {
    val hasContent: Boolean get() = recovery != null || turnFailure != null || otherFailures.isNotEmpty() || guestDisconnected
}

internal fun ConversationState.transcriptNotices(
    rows: List<TranscriptRow>,
    connection: ConversationConnection,
    notice: ConversationRunNotice?,
    finding: Boolean,
    editing: Boolean,
): TranscriptNotices {
    val latest = rows.firstOrNull()?.key
    val turn = when (notice) {
        is ConversationRunNotice.Recovering -> notice.turnKey
        is ConversationRunNotice.Failed -> notice.turnKey
        null -> null
    }
    val turnRow = rows.firstOrNull {
        when (it) {
            is TranscriptRow.Message -> it.detailsKey == turn && turn != null
            is TranscriptRow.WorkHeader -> it.key == turn
            is TranscriptRow.WorkStep, is TranscriptRow.ToolGroup -> false
        }
    }?.key ?: latest
    val execution = (notice as? ConversationRunNotice.Failed)?.let {
        it.error?.detail ?: L10n.text("上一轮执行失败。")
    }
    val executionLabel = execution?.let(L10n::diagnostic)
    val failures = listOfNotNull(transcript.observationFailure, transcript.failure, failure?.takeUnless { editing }, composer.failure?.takeUnless { finding })
        .filter { it.isNotBlank() && it != execution && it != executionLabel }
        .distinct()
    return TranscriptNotices(
        turnRow, latest, (notice as? ConversationRunNotice.Recovering)?.takeUnless { finding },
        executionLabel?.takeUnless { finding }, failures,
        controls.guestConnectionLost && !connection.interrupted,
    )
}

internal fun RuntimeRetry.attemptLabel(): String? = when (this) {
    is RuntimeRetry.Waiting -> L10n.text("第 {0} 次，共 {1} 次", attempt, maximum)
    is RuntimeRetry.Attempted -> L10n.text("第 {0} 次，共 {1} 次", attempt, maximum)
    else -> null
}

private fun RuntimeFailureKind.recoveryLabel(): String = when (this) {
    RuntimeFailureKind.SERVER_OVERLOADED -> L10n.text("执行端繁忙")
    RuntimeFailureKind.RATE_LIMITED -> L10n.text("请求受频率限制")
    RuntimeFailureKind.UNAUTHORIZED -> L10n.text("执行端登录失效")
    RuntimeFailureKind.QUOTA_EXCEEDED -> L10n.text("执行端额度用尽")
    RuntimeFailureKind.MODEL_UNAVAILABLE -> L10n.text("所选模型不可用")
    RuntimeFailureKind.INPUT_TOO_LARGE -> L10n.text("输入超出上下文上限")
    RuntimeFailureKind.OTHER -> L10n.text("执行端报告错误")
}

internal fun RuntimeRetry.recoverySummary(reason: String): String = when (this) {
    is RuntimeRetry.Waiting -> L10n.text("{0}，等待第 {1} 次重试（共 {2} 次）", reason, attempt, maximum)
    is RuntimeRetry.Attempted -> L10n.text("{0}，正在第 {1} 次重试（共 {2} 次）", reason, attempt, maximum)
    else -> reason
}

internal fun RuntimeRetry.recordOutcome(): String = when (this) {
    RuntimeRetry.Native -> L10n.text("代理正在重试")
    is RuntimeRetry.Waiting -> L10n.text("第 {0}/{1} 次重试将于 {2} 开始", attempt, maximum, formatMessageTime(atUnixMs))
    is RuntimeRetry.Attempted -> L10n.text("已发起第 {0}/{1} 次重试", attempt, maximum)
    is RuntimeRetry.Exhausted -> L10n.text("重试 {value} 次后仍未恢复", attempts)
    RuntimeRetry.Cancelled -> L10n.text("已停止重试")
    RuntimeRetry.Recovered -> L10n.text("已恢复")
}

private fun RuntimeRetry.recoveryPhase(): String = when (this) {
    is RuntimeRetry.Waiting -> L10n.text("等待重试")
    is RuntimeRetry.Attempted -> L10n.text("正在重试")
    else -> L10n.text("代理正在重试")
}

@Composable
internal fun AutomaticRecoveryNotice(
    notice: ConversationRunNotice.Recovering,
    stopping: Boolean,
    openAfterKeyboardDismissal: (() -> Unit) -> Unit,
) {
    var details by remember(notice.turnKey) { mutableStateOf(false) }
    Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, bottom = 6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                Text(if (stopping) L10n.text("正在停止自动恢复") else L10n.text("正在自动恢复"), Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
                TextButton(onClick = { openAfterKeyboardDismissal { details = true } }) { Text(L10n.text("详情")) }
            }
            if (!stopping) Text(
                notice.retry.recoverySummary(notice.failure.recoveryLabel()),
                modifier = Modifier.padding(start = 24.dp).semantics { liveRegion = LiveRegionMode.Polite },
                style = MaterialTheme.typography.bodySmall,
            )
        }
    }
    if (details) RecoveryDetails(notice) { details = false }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RecoveryDetails(notice: ConversationRunNotice.Recovering, dismiss: () -> Unit) {
    val retry = notice.retry
    val summary = listOfNotNull(
        (retry as? RuntimeRetry.Waiting)?.let { L10n.text("计划 {value} 重试", formatMessageTime(it.atUnixMs)) },
        retry.attemptLabel(),
    ).joinToString(L10n.text("，"))
    ModalBottomSheet(onDismissRequest = dismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        LazyColumn(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 16.dp)) {
            item {
                Column(Modifier.padding(top = 8.dp, bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(L10n.text("恢复记录"), style = MaterialTheme.typography.titleLarge, modifier = Modifier.semantics { heading() })
                    Text(retry.recoveryPhase(), style = MaterialTheme.typography.titleMedium)
                    if (summary.isNotEmpty()) {
                        Text(summary, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            item {
                Text(L10n.text("错误记录"), style = MaterialTheme.typography.titleSmall, modifier = Modifier.semantics { heading() })
            }
            items(notice.records.asReversed().sortedByDescending { it.time ?: Long.MIN_VALUE }) { record ->
                Column(Modifier.padding(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    record.time?.let { Text(formatMessageTime(it), style = MaterialTheme.typography.labelMedium) }
                    Text(record.error.failure.recoveryLabel(), style = MaterialTheme.typography.bodyLarge)
                    record.error.retry?.let {
                        Text(it.recordOutcome(), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                    }
                    if (record.error.detail.isNotBlank()) {
                        Text(L10n.diagnostic(record.error.detail), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
        }
    }
}
