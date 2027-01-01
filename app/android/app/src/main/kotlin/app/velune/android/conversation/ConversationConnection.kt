package app.velune.android

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

internal enum class ConversationDeviceIndicator { COMPUTER, RECONNECTING, RETRY, OFFLINE }

internal data class ConversationConnection(
    val indicator: ConversationDeviceIndicator = ConversationDeviceIndicator.COMPUTER,
    val interrupted: Boolean = false,
    val terminal: DeviceStatus? = null,
) {
    val summary: String? get() = terminal?.text ?: when (indicator) {
        ConversationDeviceIndicator.COMPUTER -> null
        ConversationDeviceIndicator.RECONNECTING -> L10n.text("正在重新连接")
        ConversationDeviceIndicator.RETRY -> L10n.text("暂时无法连接设备")
        ConversationDeviceIndicator.OFFLINE -> L10n.text("手机未联网，联网后可发送")
    }

    val inputUnavailable: Boolean get() = indicator == ConversationDeviceIndicator.OFFLINE
}

internal fun conversationConnection(
    terminal: DeviceStatus?,
    offline: Boolean,
    recovering: Boolean,
    recovery: DeviceStatus?,
): ConversationConnection = when {
    terminal != null -> ConversationConnection(interrupted = true, terminal = terminal)
    offline -> ConversationConnection(ConversationDeviceIndicator.OFFLINE, interrupted = true)
    !recovering -> ConversationConnection()
    recovery?.tone == Tone.Attention -> ConversationConnection(ConversationDeviceIndicator.RETRY, interrupted = true)
    recovery != null -> ConversationConnection(ConversationDeviceIndicator.RECONNECTING, interrupted = true)
    else -> ConversationConnection(interrupted = true)
}

@Composable
internal fun TerminalConversationConnection(status: DeviceStatus, openProblems: (() -> Unit)?, retry: () -> Unit) {
    val spacing = LocalAppearance.current.spacingScale
    Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, modifier = Modifier.fillMaxWidth()) {
        Row(Modifier.padding(horizontal = 16.dp * spacing), verticalAlignment = Alignment.CenterVertically) {
            StatusDot(status.tone, size = 7.dp)
            Text(
                status.text,
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.weight(1f).padding(start = 8.dp),
            )
            TextButton(onClick = openProblems ?: retry) {
                Text(if (openProblems == null) L10n.text("重试连接") else L10n.text("问题与诊断"))
            }
        }
    }
}
