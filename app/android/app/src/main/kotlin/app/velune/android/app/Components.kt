package app.velune.android

import android.content.ClipData
import android.text.format.DateUtils
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalOnBackPressedDispatcherOwner
import androidx.activity.findViewTreeOnBackPressedDispatcherOwner
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.TextButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalView
import kotlinx.coroutines.launch
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

@Composable
internal fun FailureDetailsDialog(message: String, dismiss: () -> Unit) {
    val copy = rememberCopy()
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(L10n.text("错误详情")) },
        text = {
            SelectionContainer(Modifier.verticalScroll(rememberScrollState())) {
                Text(message, style = MaterialTheme.typography.bodyMedium)
            }
        },
        confirmButton = { TextButton(onClick = dismiss) { Text(L10n.text("关闭")) } },
        dismissButton = { CopyIconButton(MaterialTheme.typography.bodyMedium, L10n.text("复制全文")) { copy(message) } },
    )
}

@Composable
internal fun SheetBackHandler(enabled: Boolean, onBack: () -> Unit) {
    LocalView.current.findViewTreeOnBackPressedDispatcherOwner()?.let { owner ->
        CompositionLocalProvider(LocalOnBackPressedDispatcherOwner provides owner) {
            BackHandler(enabled = enabled, onBack = onBack)
        }
    }
}

@Composable
fun StatusDot(tone: Tone, modifier: Modifier = Modifier, size: Dp = 8.dp) {
    Box(modifier.size(size).background(tone.color(), CircleShape))
}

data class HarnessLabel(
    val id: String,
    val name: String,
    val family: String?,
    val enabled: Boolean,
    val environment: String? = null,
    val permissionLabels: Map<String, String> = emptyMap(),
    val customEnvironmentName: String? = null,
    val agentEnabled: Boolean = enabled,
    val environmentId: String? = null,
) {
    val environmentLabel: String?
        get() = if (customEnvironmentName == null) environment?.let { L10n.text(it) } else environment
    val displayName: String
        get() = if (enabled) name else L10n.text("{value}（已停用）", name)
    val availabilityMessage: String?
        get() = when {
            enabled -> null
            !agentEnabled -> L10n.text("所选代理已停用。请启用代理，或重新选择。")
            else -> L10n.text(
                "运行环境「{value}」已停用。请启用运行环境，或重新选择代理。",
                customEnvironmentName ?: environmentLabel ?: L10n.text("未确认"),
            )
        }
}

@Composable
fun HarnessBadge(
    label: HarnessLabel?,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
    muted: Boolean = false,
    adjacentTitle: String? = null,
) {
    val (text, color) = when (label?.family) {
        "claude-code" -> "CC" to Color(0xFFAB4B2E)
        "codex" -> "Cx" to Color(0xFF3C3C43)
        "pi" -> "Pi" to Color(0xFF6951C6)
        "deepseek-harness" -> "DS" to Color(0xFF3F59D8)
        "acp" -> "A" to Color(0xFF00776B)
        else -> (label?.name?.take(1)?.uppercase() ?: "?") to MaterialTheme.colorScheme.secondary
    }
    Surface(
        color = if (muted) MaterialTheme.colorScheme.secondaryContainer else color,
        contentColor = if (muted) MaterialTheme.colorScheme.onSecondaryContainer else Color.White,
        shape = RoundedCornerShape(size * 0.28f), modifier = modifier.size(size),
    ) {
        Box(contentAlignment = Alignment.Center) {
            val font = with(LocalDensity.current) { (size * 0.42f).toSp() }
            Text(
                text, fontSize = font, fontWeight = FontWeight.Bold, lineHeight = font, maxLines = 1,
                modifier = Modifier.clearAndSetSemantics {
                    if (label != null && label.name != adjacentTitle) contentDescription = label.name
                },
            )
        }
    }
}

@Composable
fun Pill(text: String, container: Color, content: Color, modifier: Modifier = Modifier) {
    Surface(color = container, contentColor = content, shape = RoundedCornerShape(6.dp), modifier = modifier) {
        Text(text, style = MaterialTheme.typography.labelSmall, maxLines = 1, modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp))
    }
}

@Composable
fun EmptyState(icon: ImageVector, title: String, body: String? = null, action: (@Composable () -> Unit)? = null) {
    EmptyState(
        visual = { Icon(icon, contentDescription = null, modifier = Modifier.size(40.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) },
        title = title, body = body, action = action,
    )
}

@Composable
fun EmptyState(visual: @Composable () -> Unit, title: String, body: String? = null, action: (@Composable () -> Unit)? = null) {
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 32.dp, vertical = 72.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        visual()
        Text(title, style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
        body?.let {
            Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center, modifier = Modifier.widthIn(max = 360.dp))
        }
        action?.let { Spacer(Modifier.height(4.dp)); it() }
    }
}

fun relativeTime(unixMs: Long): String =
    DateUtils.getRelativeTimeSpanString(unixMs, System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS, DateUtils.FORMAT_ABBREV_RELATIVE).toString()

private val sameDayTime = DateTimeFormatter.ofPattern("HH:mm")
private val sameYearTime = DateTimeFormatter.ofPattern("MM-dd HH:mm")
private val otherYearTime = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm")

fun formatMessageTime(unixMs: Long): String {
    val zone = ZoneId.systemDefault()
    val time = Instant.ofEpochMilli(unixMs).atZone(zone)
    val today = LocalDate.now(zone)
    return when {
        time.toLocalDate() == today -> time.format(sameDayTime)
        time.year == today.year -> time.format(sameYearTime)
        else -> time.format(otherYearTime)
    }
}

fun duration(ms: ULong): String {
    if (ms in 1uL..999uL) return L10n.text("{value} 毫秒", ms)
    val seconds = (ms / 1_000uL).toLong()
    return when {
        seconds < 60 -> L10n.text("{value} 秒", seconds)
        seconds < 3_600 -> L10n.text("{0} 分 {1} 秒", seconds / 60, seconds % 60)
        else -> L10n.text("{0} 小时 {1} 分", seconds / 3_600, seconds % 3_600 / 60)
    }
}

fun lastPathComponent(path: String): String = path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\').ifEmpty { path }

@Composable
fun rememberCopy(onCopied: () -> Unit = {}): (String) -> Unit {
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    return { text ->
        scope.launch {
            clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("Velune", text)))
            onCopied()
        }
    }
}

@Composable
fun Banner(text: String) {
    Surface(color = MaterialTheme.colorScheme.errorContainer, contentColor = MaterialTheme.colorScheme.onErrorContainer, modifier = Modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite }) {
        Text(text, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
    }
}
