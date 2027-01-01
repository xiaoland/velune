package app.velune.android

import android.provider.Settings
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext

/**
 * The "in progress" text effect shared with the Mac and iPad (DESIGN.md, 进行中的呈现): a soft
 * highlight sweeping left to right every 2 s over text at 45% opacity. With animations turned off
 * in system settings the text stays static in its secondary color.
 */
internal fun Modifier.transcriptShimmer(active: Boolean): Modifier = if (!active) this else composed {
    val context = LocalContext.current
    val animated = Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) != 0f
    if (!animated) return@composed Modifier
    val phase by rememberInfiniteTransition(label = "transcript shimmer").animateFloat(
        initialValue = 0f, targetValue = 1f,
        animationSpec = infiniteRepeatable(tween(2_000, easing = LinearEasing), RepeatMode.Restart),
        label = "transcript shimmer phase",
    )
    Modifier
        .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithContent {
            drawContent()
            val center = -0.85f + 2.7f * phase
            fun stop(offset: Float) = (center + offset).coerceIn(0f, 1f)
            drawRect(
                brush = Brush.horizontalGradient(
                    colorStops = arrayOf(
                        stop(-0.15f) to Color.Black.copy(alpha = 0.45f),
                        stop(0f) to Color.Black,
                        stop(0.15f) to Color.Black.copy(alpha = 0.45f),
                    ),
                    startX = 0f, endX = size.width,
                ),
                blendMode = BlendMode.DstIn,
            )
        }
}
