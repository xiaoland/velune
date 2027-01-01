package app.velune.android

import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged

// Browsing an active forward keeps only the endpoint alive. Session refresh
// and controller activity still follow the visibility of the actual window.
internal fun endpointActivity(visible: Flow<Boolean>, forwarding: Flow<Boolean>): Flow<Boolean> =
    combine(visible, forwarding) { foreground, service -> foreground || service }

@OptIn(FlowPreview::class)
internal suspend fun runRemoteForeground(
    foreground: Flow<Boolean>,
    graceMs: Long = 5_000L,
    runEndpoint: suspend () -> Unit,
) {
    foreground.distinctUntilChanged()
        .debounce { if (it) 0L else graceMs }
        .distinctUntilChanged()
        .collectLatest { if (it) runEndpoint() }
}
