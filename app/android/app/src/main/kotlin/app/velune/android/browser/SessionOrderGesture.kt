package app.velune.android

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

// Compare input timestamps too. After a slow frame, DOWN and UP can be delivered
// together, before the system long-press timer has had a chance to run.
internal class HeldSession(private val start: Offset, private val slop: Float, val timeout: Long) {
    enum class Phase { Waiting, Scrolling, Holding, Dragging }
    var phase = Phase.Waiting
        private set

    fun track(at: Offset, elapsed: Long): Phase {
        val moved = (at - start).getDistance() > slop
        phase = when {
            phase == Phase.Dragging || phase == Phase.Scrolling -> phase
            phase == Phase.Waiting && elapsed < timeout -> if (moved) Phase.Scrolling else Phase.Waiting
            moved -> Phase.Dragging
            else -> Phase.Holding
        }
        return phase
    }
}

@Composable
internal fun Modifier.sessionOrderGestures(order: SessionOrder): Modifier {
    if (order.moves.isEmpty()) return this
    val haptics = LocalHapticFeedback.current
    // Listen on the list. LazyColumn may dispose the original row during edge scrolling.
    return pointerInput(order) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            val item = order.rowAt(down.position.y) ?: return@awaitEachGesture
            val move = order.moves[item.key] ?: return@awaitEachGesture
            val row = move.node.row
            if (!move.canDrag || order.busy(row.key)) return@awaitEachGesture
            val held = HeldSession(down.position, viewConfiguration.touchSlop, viewConfiguration.longPressTimeoutMillis)
            val grabY = down.position.y - item.offset
            var remaining = held.timeout
            try {
                while (true) {
                    val waiting = held.phase == HeldSession.Phase.Waiting
                    val event = if (waiting) withTimeoutOrNull(remaining) {
                        awaitPointerEvent(PointerEventPass.Initial)
                    } else awaitPointerEvent(PointerEventPass.Initial)
                    if (event == null) {
                        held.track(down.position, held.timeout)
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        continue
                    }
                    val change = event.changes.singleOrNull() ?: break
                    if (change.id != down.id || change.isConsumed) break
                    val at = change.position
                    if (at.x !in 0f..size.width.toFloat() || at.y !in 0f..size.height.toFloat()) break
                    val elapsed = change.uptimeMillis - down.uptimeMillis
                    when (held.track(at, elapsed)) {
                        HeldSession.Phase.Scrolling -> break
                        HeldSession.Phase.Waiting -> {
                            if (!change.pressed || awaitPointerEvent(PointerEventPass.Final).changes.any { it.isConsumed }) break
                            remaining = held.timeout - elapsed
                            continue
                        }
                        HeldSession.Phase.Holding, HeldSession.Phase.Dragging -> change.consume()
                    }
                    if (waiting) haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    val dragging = held.phase == HeldSession.Phase.Dragging
                    if (dragging) order.update(SessionDrag(move, grabY, at, null))
                    if (!change.pressed) {
                        if (dragging) move.moveTo(order.drag?.destination) else order.menu(row)
                        break
                    }
                }
            } finally {
                order.drag = null
            }
        }
    }
}

@Composable
internal fun Modifier.sessionInsertion(order: SessionOrder, key: String): Modifier {
    val drag = order.drag ?: return this
    if (drag.source.node.row.key == key) return alpha(.3f)
    val target = drag.destination ?: return this
    if (drag.source.insertionKey(target) != key) return this
    val color = MaterialTheme.colorScheme.primary
    return drawWithContent {
        drawContent()
        val stroke = 2.dp.toPx()
        val y = if (drag.source.index < target) size.height - stroke / 2 else stroke / 2
        drawLine(color, Offset(16.dp.toPx(), y), Offset(size.width - 16.dp.toPx(), y), stroke)
    }
}

@Composable
internal fun SessionDragPreview(order: SessionOrder, showDevice: Boolean, projectScoped: Boolean) {
    val drag = order.drag ?: return
    val edge = with(LocalDensity.current) { 52.dp.toPx() }
    LaunchedEffect(order) {
        var previous = withFrameNanos { it }
        while (true) {
            val now = withFrameNanos { it }
            val current = order.drag ?: break
            val y = current.at.y
            val bottom = order.list.layoutInfo.viewportEndOffset - edge
            val speed = when {
                y < edge -> y - edge
                y > bottom -> y - bottom
                else -> 0f
            }
            if (speed != 0f) {
                order.list.scrollBy(speed * 12f * ((now - previous) / 1e9f).coerceAtMost(.05f))
                order.drag?.let(order::update)
            }
            previous = now
        }
    }
    val source = drag.source
    val section = source.group.section
    Box(Modifier.fillMaxWidth().offset { IntOffset(0, (drag.at.y - drag.grabY).roundToInt()) }
        .clearAndSetSemantics {}.padding(horizontal = 6.dp)) {
        Surface(
            shape = MaterialTheme.shapes.medium, shadowElevation = 6.dp,
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
        ) {
            SessionItem(
                source.node.row, source.node, toggleFork = {},
                showDevice = showDevice && !section.foldable, showProject = !projectScoped && !section.isProject,
                open = {}, longPress = null, manage = {},
            )
        }
    }
}
