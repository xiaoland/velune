package app.velune.android

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.Computer
import androidx.compose.material.icons.outlined.SignalWifiOff
import androidx.compose.material.icons.outlined.WarningAmber
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.AlignmentLine
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.LastBaseline
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.constrainHeight
import androidx.compose.ui.unit.constrainWidth
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.isSpecified
import androidx.compose.ui.unit.sp

@Composable
internal fun LocationMetadata(
    project: String?,
    device: String?,
    environment: String?,
    style: TextStyle,
    status: Pair<String, Tone>? = null,
    deviceFirst: Boolean = false,
    deviceIndicator: ConversationDeviceIndicator = ConversationDeviceIndicator.COMPUTER,
    retryDevice: (() -> Unit)? = null,
    deviceMiddleEllipsis: Boolean = deviceFirst,
) {
    Layout(content = {
        status?.let { (label, tone) -> Text(label, color = tone.color(), style = style, maxLines = 1) }
        val name = device ?: if (deviceIndicator != ConversationDeviceIndicator.COMPUTER) L10n.text("设备") else null
        if (deviceFirst && name != null) DeviceSegment(name, style, deviceMiddleEllipsis, deviceIndicator, retryDevice)
        project?.let { LocationSegment(it, Icons.Outlined.Folder, style) }
        if (!deviceFirst && name != null) DeviceSegment(name, style, deviceMiddleEllipsis, deviceIndicator, retryDevice)
        environment?.let { LocationSegment(it, Icons.Outlined.Dns, style) }
    }) { items, constraints ->
        val gap = 8.dp.roundToPx()
        val minimum = (if (status == null) 1 else 2).coerceAtMost(items.size)
        var count = items.size
        if (count > minimum && constraints.hasBoundedWidth) {
            val widths = items.map { it.maxIntrinsicWidth(Constraints.Infinity) }
            var width = widths.sum() + gap * (count - 1)
            while (count > minimum && width > constraints.maxWidth) {
                width -= widths[--count] + gap
            }
        }
        var remaining = constraints.maxWidth
        val visible = List(count) { index ->
            items[index].measure(constraints.copy(minWidth = 0, minHeight = 0, maxWidth = remaining)).also {
                if (remaining != Constraints.Infinity) remaining = (remaining - it.width - gap).coerceAtLeast(0)
            }
        }
        val baselines = visible.map { it[FirstBaseline].takeUnless { value -> value == AlignmentLine.Unspecified } ?: it.height / 2 }
        val baseline = baselines.maxOrNull() ?: 0
        val height = baseline + (visible.indices.maxOfOrNull { visible[it].height - baselines[it] } ?: 0)
        val measuredWidth = visible.sumOf { it.width } + gap * (count - 1).coerceAtLeast(0)
        layout(constraints.constrainWidth(measuredWidth), constraints.constrainHeight(height),
            mapOf(FirstBaseline to baseline, LastBaseline to baseline)) {
            var x = 0
            visible.forEachIndexed { index, item ->
                item.placeRelative(x, baseline - baselines[index])
                x += item.width + gap
            }
        }
    }
}

@Composable
private fun DeviceSegment(
    label: String,
    style: TextStyle,
    middleEllipsis: Boolean,
    indicator: ConversationDeviceIndicator,
    retry: (() -> Unit)?,
) {
    val modifier = if (indicator == ConversationDeviceIndicator.RETRY && retry != null) {
        Modifier.clickable(role = Role.Button, onClickLabel = L10n.text("重试连接"), onClick = retry)
    } else Modifier
    val overflow = if (middleEllipsis) TextOverflow.MiddleEllipsis else TextOverflow.Ellipsis
    LocationSegment(label, style, overflow, modifier) { size ->
        when (indicator) {
            ConversationDeviceIndicator.COMPUTER -> Icon(Icons.Outlined.Computer, null, Modifier.size(size))
            ConversationDeviceIndicator.RECONNECTING -> {
                val transition = rememberInfiniteTransition(label = "device connection")
                val angle by transition.animateFloat(
                    initialValue = 0f, targetValue = 360f,
                    animationSpec = infiniteRepeatable(tween(1_000, easing = LinearEasing)),
                    label = "refresh rotation",
                )
                Icon(Icons.Filled.Refresh, L10n.text("正在重新连接"), Modifier.size(size).graphicsLayer { rotationZ = angle })
            }
            ConversationDeviceIndicator.RETRY -> Icon(
                Icons.Outlined.WarningAmber, L10n.text("暂时无法连接设备"), Modifier.size(size), tint = Tone.Attention.color(),
            )
            ConversationDeviceIndicator.OFFLINE -> Icon(
                Icons.Outlined.SignalWifiOff, L10n.text("手机未联网，联网后可发送"), Modifier.size(size),
            )
        }
    }
}

@Composable
private fun LocationSegment(label: String, icon: ImageVector, style: TextStyle) {
    LocationSegment(label, style) { size -> Icon(icon, null, Modifier.size(size)) }
}

@Composable
private fun LocationSegment(
    label: String,
    style: TextStyle,
    overflow: TextOverflow = TextOverflow.Ellipsis,
    modifier: Modifier = Modifier,
    icon: @Composable (Dp) -> Unit,
) {
    val color = MaterialTheme.colorScheme.onSurfaceVariant
    val iconSize = with(LocalDensity.current) { (if (style.fontSize.isSpecified) style.fontSize else 14.sp).toDp() }
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        CompositionLocalProvider(LocalContentColor provides color) {
            icon(iconSize)
        }
        Text(label, Modifier.weight(1f, fill = false), color = color, style = style, maxLines = 1, overflow = overflow)
    }
}
