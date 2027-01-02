package app.velune.android

import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imeAnimationSource
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.offset
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.first

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun rememberComposerDock(): ComposerDock {
    val ime = WindowInsets.ime
    val nav = WindowInsets.navigationBars
    val start = WindowInsets.imeAnimationSource
    val end = WindowInsets.imeAnimationTarget
    return remember(ime, nav, start, end) { ComposerDock(ime, nav, start, end) }
}

@Composable
internal fun rememberOpenAfterKeyboardDismissal(): (() -> Unit) -> Unit {
    val ime = WindowInsets.ime
    val density = LocalDensity.current
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val (pending, setPending) = remember { mutableStateOf<(() -> Unit)?>(null) }
    LaunchedEffect(pending) {
        val open = pending ?: return@LaunchedEffect
        snapshotFlow { ime.getBottom(density) }.first { it == 0 }
        setPending(null)
        open()
    }
    return { open ->
        focus.clearFocus()
        if (ime.getBottom(density) > 0) {
            keyboard?.hide()
            setPending(open)
        } else {
            setPending(null)
            open()
        }
    }
}

internal data class ComposerDockFrame(
    val horizontalInsetDp: Float,
    val restingGapDp: Float,
    val topRadiusDp: Float,
    val bottomRadiusDp: Float,
)

internal fun composerDockFrame(progress: Float): ComposerDockFrame {
    val docked = progress.coerceIn(0f, 1f)
    return ComposerDockFrame(
        horizontalInsetDp = 12f * (1f - docked),
        restingGapDp = 8f * (1f - docked),
        topRadiusDp = 24f - 4f * docked,
        bottomRadiusDp = 24f * (1f - docked),
    )
}

internal class ComposerDock(
    private val ime: WindowInsets,
    private val nav: WindowInsets,
    private val start: WindowInsets,
    private val end: WindowInsets,
) {
    private fun progress(density: Density): Float = with(density) {
        val floor = nav.getBottom(this)
        val current = ime.getBottom(this) - floor
        if (current <= 0) return 0f
        val from = start.getBottom(this) - floor
        val to = end.getBottom(this) - floor
        if (from > 0 && to > 0) return 1f
        val height = maxOf(from, to).takeIf { it > 0 } ?: 96.dp.roundToPx()
        return (current.toFloat() / height).coerceAtMost(1f)
    }

    // Keep controls aligned to the resting card as the editor expands to the IME edges.
    fun Modifier.controlPadding(): Modifier = layout { measurable, constraints ->
        val inset = composerDockFrame(0f).horizontalInsetDp.dp.roundToPx() -
            composerDockFrame(progress(this)).horizontalInsetDp.dp.roundToPx()
        val child = measurable.measure(constraints.offset(horizontal = -2 * inset))
        layout(child.width + 2 * inset, child.height) { child.placeRelative(inset, 0) }
    }

    fun outerPadding(): Modifier = Modifier.layout { measurable, constraints ->
        val frame = composerDockFrame(progress(this))
        val horizontal = frame.horizontalInsetDp.dp.roundToPx()
        val top = 4.dp.roundToPx()
        val bottom = frame.restingGapDp.dp.roundToPx()
        val child = measurable.measure(constraints.offset(horizontal = -2 * horizontal, vertical = -(top + bottom)))
        layout(child.width + 2 * horizontal, child.height + top + bottom) {
            child.placeRelative(horizontal, top)
        }
    }

    fun background(fill: Color, divider: Color): Modifier = Modifier.drawWithCache {
        val docked = progress(this)
        val frame = composerDockFrame(docked)
        val line = 1.dp.toPx()
        val inset = line * docked / 2f
        val top = CornerRadius(frame.topRadiusDp.dp.toPx())
        val bottom = CornerRadius(frame.bottomRadiusDp.dp.toPx())
        val path = Path().apply {
            addRoundRect(RoundRect(inset, inset, size.width - inset, size.height, top, top, bottom, bottom))
        }
        onDrawBehind {
            drawPath(path, fill)
            if (docked > 0f) {
                clipRect(bottom = size.height - line) {
                    drawPath(path, divider.copy(alpha = divider.alpha * docked), style = Stroke(line))
                }
            }
        }
    }
}
