package app.velune.android

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.compactTokens
import app.velune.bindings.application.turnTokenDisplay
import app.velune.bindings.conversation.TurnSettings

internal fun TurnSettings.runtimeName(harness: HarnessLabel?): String? =
    runtimeId?.takeIf(String::isNotBlank)?.let { harness?.name ?: it }

@Composable
internal fun TurnDetailsPage(work: TranscriptEntry.Work, harness: HarnessLabel?, back: (() -> Unit)?) {
    val settings = work.settings
    val configuration = listOfNotNull(
        settings?.runtimeName(harness)?.let { L10n.text("代理") to it },
        settings?.model?.takeIf(String::isNotBlank)?.let { L10n.text("模型") to it },
        L10n.text("推理强度") to (settings?.effort?.takeIf(String::isNotBlank) ?: L10n.text("未记录")),
        settings?.permissionMode?.takeIf(String::isNotBlank)?.let { L10n.text("权限") to (harness?.permissionLabels?.get(it)?.let { label -> L10n.text(label) } ?: it) },
        work.durationMs?.let { L10n.text("用时") to L10n.text("{value} 毫秒", it) },
    )
    val measured = work.usage
    val total = measured?.let(::turnTokenDisplay)
    val usage = listOfNotNull(
        total?.let { DetailRow(L10n.text("本轮 Token"), L10n.text(it.shown), it.exact) },
        measured?.contextTokens?.let { tokens ->
            val count = compactTokens(tokens)
            val shown = measured.contextWindow?.let { window -> "$count / ${compactTokens(window)}" } ?: count
            DetailRow(L10n.text("结束时上下文"), shown, tokens.toString())
        },
    )

    SheetPageTitle(L10n.text("本轮执行详情"), back)
    Column(
        Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 24.dp, end = 24.dp, bottom = 24.dp, top = 8.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        TurnDetailSection(L10n.text("执行配置"), configuration.map { (label, value) -> DetailRow(label, value) })
        if (usage.isNotEmpty()) TurnDetailSection(L10n.text("Token 用量"), usage)
    }
}

private data class DetailRow(val label: String, val value: String, val exact: String? = null)

@Composable
private fun TurnDetailSection(title: String, rows: List<DetailRow>) {
    val context = LocalContext.current
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            title, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.semantics { heading() },
        )
        for ((label, value, exact) in rows) {
            if (exact != null) {
                CopyableValueTarget(
                    label, value,
                    copy = {
                        context.getSystemService(ClipboardManager::class.java)
                            .setPrimaryClip(ClipData.newPlainText(label, exact))
                    },
                    modifier = Modifier.fillMaxWidth(),
                ) { copied ->
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Text(label, Modifier.weight(2f), style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                        CopyableValue(value, MaterialTheme.typography.bodyMedium, copied, modifier = Modifier.weight(3f))
                    }
                }
            } else {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    Text(label, Modifier.weight(2f), style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                    SelectionContainer(Modifier.weight(3f)) {
                        Text(value, Modifier.fillMaxWidth(), style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.End)
                    }
                }
            }
        }
    }
}
