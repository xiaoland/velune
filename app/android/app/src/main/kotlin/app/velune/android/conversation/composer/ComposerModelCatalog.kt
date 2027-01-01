package app.velune.android

import app.velune.bindings.application.ComposerCatalog
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.RuntimeModelCatalog
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

internal data class ComposerCatalogTarget(val runtimeId: String, val conversationId: String?, val projectId: String?)

internal class ComposerModelCatalog(
    private val scope: CoroutineScope,
    private val fetch: suspend (ComposerCatalogTarget) -> RuntimeModelCatalog,
) {
    private class Request(val target: ComposerCatalogTarget)
    private var current: Request? = null
    private var loaded: Pair<ComposerCatalogTarget, RuntimeModelCatalog>? = null
    private var failed: Pair<ComposerCatalogTarget, String>? = null
    /** An announcement came while a read was on its way: that read may have missed the end of the refresh. */
    private var announcedDuringRead = false

    fun models(target: ComposerCatalogTarget): List<RuntimeModel>? = loaded?.takeIf { it.first == target }?.second?.models
    fun failure(target: ComposerCatalogTarget): String? = failed?.takeIf { it.first == target }?.second
    /** Reading, or showing a list the host is still refreshing: the picker says so instead of looking final. */
    fun loading(target: ComposerCatalogTarget): Boolean =
        current?.target == target || loaded?.takeIf { it.first == target }?.second?.refreshing == true
    /** The list is the last one read: the latest refresh failed. Secondary information, not an error. */
    fun staleNote(target: ComposerCatalogTarget): String? {
        val shown = loaded?.takeIf { it.first == target }?.second ?: return null
        val at = shown.observedAtMs
        if (shown.refreshing || shown.refreshFailure == null || at == null) return null
        val time = java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM, java.text.DateFormat.SHORT)
            .format(java.util.Date(at.toLong()))
        return L10n.text("上次更新于 {0}，刷新失败", time)
    }
    fun observation(target: ComposerCatalogTarget): ComposerCatalog = when {
        loading(target) -> ComposerCatalog.Loading(models(target))
        failure(target) != null || loaded?.takeIf { it.first == target }?.second?.refreshFailure != null -> ComposerCatalog.Failed(models(target))
        else -> models(target)?.let { ComposerCatalog.Ready(it) } ?: ComposerCatalog.Unrequested
    }

    fun invalidateModels() {
        current = null
        loaded = null
        failed = null
    }

    /**
     * The host announced a different list for some runtime: read it again and swap it in
     * place. The old list stays visible meanwhile and a failed read keeps it.
     */
    fun refresh(
        currentRequest: () -> ComposerCatalogTarget,
        changed: () -> Unit,
    ) {
        val target = currentRequest()
        if (current != null) announcedDuringRead = true
        if (loaded?.first != target || current != null) return
        scope.launch {
            val observed = try {
                fetch(target)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                // The host is out of reach: keep the list, stop saying a refresh is under way.
                val shown = loaded?.takeIf { it.first == target }
                if (shown != null && target == currentRequest() && current == null) {
                    loaded = target to shown.second.copy(refreshing = false)
                    changed()
                }
                return@launch
            }
            if (loaded?.first == target && target == currentRequest() && current == null) {
                loaded = target to observed
                changed()
            }
        }
    }

    fun load(
        target: ComposerCatalogTarget,
        currentRequest: () -> ComposerCatalogTarget,
        changed: () -> Unit,
    ) {
        if (loading(target)) return
        if (models(target) != null) return
        invalidateModels()
        announcedDuringRead = false
        val request = Request(target)
        current = request
        changed()
        scope.launch {
            try {
                val observed = fetch(target)
                if (current === request && target == currentRequest()) {
                    loaded = target to observed
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (current === request && target == currentRequest()) failed = target to error.describe()
            } finally {
                if (current === request) {
                    current = null
                    if (target == currentRequest()) changed()
                    if (announcedDuringRead && loaded?.second?.refreshing == true) refresh(currentRequest, changed)
                }
            }
        }
    }
}

internal fun TurnExecutionState.showing(catalog: ComposerModelCatalog, target: ComposerCatalogTarget) = copy(
    catalogModels = catalog.models(target).orEmpty(),
    loadingModelCatalog = catalog.loading(target),
    modelCatalogFailure = catalog.failure(target),
    modelCatalogNote = catalog.staleNote(target),
)
