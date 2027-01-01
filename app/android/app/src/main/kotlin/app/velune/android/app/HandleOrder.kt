package app.velune.android

import androidx.compose.foundation.background
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.DragHandle
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex

// Item heights include wrapped labels. Cross the neighbour's midpoint to move past it.
internal fun draggedSlot(index: Int, distance: Float, heights: List<Int>): Int {
    var slot = index
    var remaining = distance
    if (distance > 0) {
        while (slot < heights.lastIndex && heights[slot + 1] > 0 && remaining > heights[slot + 1] / 2f) {
            slot++
            remaining -= heights[slot]
        }
    } else {
        while (slot > 0 && heights[slot - 1] > 0 && remaining < -heights[slot - 1] / 2f) {
            slot--
            remaining += heights[slot]
        }
    }
    return slot
}

// Only the grip drags. Keep the menu and all other hit targets available to the row.
@Composable
internal fun rememberHandleOrder(
    keys: List<String>,
    range: IntRange = keys.indices,
    enabled: Boolean = true,
    move: (Int, Int, List<String>) -> Unit,
): HandleOrder {
    val measured = remember { mutableStateMapOf<String, Int>() }
    val save by rememberUpdatedState(move)
    return remember(keys) {
        HandleOrder(keys, range, enabled, measured) { from, to -> save(from, to, keys) }
    }.also {
        it.range = range
        it.enabled = enabled
    }
}

internal class HandleOrder(
    private val keys: List<String>,
    range: IntRange,
    enabled: Boolean,
    private val measured: MutableMap<String, Int>,
    private val move: (Int, Int) -> Unit,
) {
    internal var range = range
    internal var enabled = enabled
    private var dragging by mutableStateOf<Int?>(null)
    internal val draggingIndex: Int? get() = dragging
    private var distance by mutableFloatStateOf(0f)
    private val heights get() = keys.mapIndexed { i, key -> if (i in range) measured[key] ?: 0 else 0 }

    @Composable
    fun row(index: Int): Modifier {
        val key = keys[index]
        DisposableEffect(key) { onDispose { measured.remove(key) } }
        val from = dragging
        val held = index == from
        val offset = if (from == null) 0f else {
            val sizes = heights
            val to = draggedSlot(from, distance, sizes)
            when {
                held -> distance
                index > from && index <= to -> -sizes[from].toFloat()
                index < from && index >= to -> sizes[from].toFloat()
                else -> 0f
            }
        }
        return Modifier.onSizeChanged { measured[key] = it.height }
            .zIndex(if (held) 1f else 0f)
            .graphicsLayer { translationY = offset }
            .then(if (held) Modifier.background(MaterialTheme.colorScheme.secondaryContainer) else Modifier)
    }

    @Composable
    fun Grip(index: Int, title: String) {
        if (index !in range || range.first == range.last) return
        fun step(delta: Int): Boolean {
            if (!enabled || index + delta !in range) return false
            move(index, index + delta)
            return true
        }
        val tint = MaterialTheme.colorScheme.onSurfaceVariant
        val gesture = if (!enabled) Modifier else Modifier.pointerInput(this, index) {
            try {
                detectDragGestures(
                    onDragStart = { distance = 0f; dragging = index },
                    onDragCancel = { dragging = null },
                    onDragEnd = {
                        val target = draggedSlot(index, distance, heights)
                        dragging = null
                        if (target != index) move(index, target)
                    },
                ) { change, delta ->
                    change.consume()
                    val sizes = heights
                    distance = (distance + delta.y).coerceIn(
                        -sizes.take(index).asReversed().takeWhile { it > 0 }.sum().toFloat(),
                        sizes.drop(index + 1).takeWhile { it > 0 }.sum().toFloat(),
                    )
                }
            } finally {
                if (dragging == index) dragging = null
            }
        }.semantics {
            customActions = buildList {
                if (index > range.first) add(CustomAccessibilityAction(L10n.text("上移")) { step(-1) })
                if (index < range.last) add(CustomAccessibilityAction(L10n.text("下移")) { step(1) })
            }
        }.onPreviewKeyEvent {
            it.type == KeyEventType.KeyDown && it.isAltPressed && when (it.key) {
                Key.DirectionUp -> step(-1)
                Key.DirectionDown -> step(1)
                else -> false
            }
        }.focusable()
        Icon(
            Icons.Outlined.DragHandle, if (enabled) L10n.text("拖动调整{value}的位置", title) else null,
            Modifier.size(48.dp).then(gesture).padding(12.dp), tint = if (enabled) tint else tint.copy(alpha = .38f),
        )
    }
}
