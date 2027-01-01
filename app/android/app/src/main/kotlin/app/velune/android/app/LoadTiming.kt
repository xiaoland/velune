package app.velune.android

import android.util.Log
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos

private const val LOAD_TAG = "VeluneLoad"

internal fun logLoad(event: String) {
    if (Log.isLoggable(LOAD_TAG, Log.DEBUG)) Log.d(LOAD_TAG, event)
}

@Composable
internal fun ReportLoadFrame(event: String, ready: Boolean) {
    if (!Log.isLoggable(LOAD_TAG, Log.DEBUG)) return
    val reported = remember(event) { mutableStateOf(false) }
    LaunchedEffect(event, ready) {
        if (ready && !reported.value) {
            withFrameNanos {}
            withFrameNanos {}
            logLoad(event)
            reported.value = true
        }
    }
}
