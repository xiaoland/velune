package app.velune.android

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first

private const val SHORTEST_READING_MS = 600L
private const val DONE_MS = 1200L

internal fun actionFeedbackRemaining(startedAt: Long, now: Long, minimumMs: Long = SHORTEST_READING_MS): Long =
    (minimumMs - (now - startedAt)).coerceAtLeast(0L)

/** What one manual read shows. Background reads never start it. */
internal class ManualReadFeedback {
    internal var presses by mutableIntStateOf(0)
    var running by mutableStateOf(false)
        internal set
    var completed by mutableStateOf(false)
        internal set

    fun begin() {
        running = true
        completed = false
        presses++
    }
}

/**
 * A read can start and finish between two frames, so its loading state may never be observed here.
 * A press therefore waits out the shortest display first, then for whatever is still loading.
 */
@Composable
internal fun rememberManualReadFeedback(key: Any?, loading: () -> Boolean, failed: () -> Boolean): ManualReadFeedback {
    val feedback = remember(key) { ManualReadFeedback() }
    val isLoading by rememberUpdatedState(loading)
    val hasFailed by rememberUpdatedState(failed)
    LaunchedEffect(feedback, feedback.presses) {
        if (feedback.presses == 0) return@LaunchedEffect
        delay(SHORTEST_READING_MS)
        snapshotFlow { isLoading() }.first { !it }
        feedback.running = false
        if (!hasFailed()) {
            feedback.completed = true
            delay(DONE_MS)
            feedback.completed = false
        }
    }
    return feedback
}
