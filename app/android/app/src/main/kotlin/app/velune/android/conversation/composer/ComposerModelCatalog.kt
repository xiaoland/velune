package app.velune.android

import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.retainRuntimeModelObservation
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

internal data class ComposerCatalogTarget(val runtimeId: String, val conversationId: String?, val projectId: String?, val modelId: String? = null)

/** A view's copy of the host observation; only the host decides freshness and settlement. */
internal class ComposerModelCatalog(
    private val scope: CoroutineScope,
    private val fetch: suspend (ComposerCatalogTarget, RuntimeModelReadMode) -> RuntimeModelCatalog,
) {
    private var target: ComposerCatalogTarget? = null
    private var shown: RuntimeModelCatalog? = null
    private var read: Job? = null
    private var generation = 0L
    private var pendingMode: RuntimeModelReadMode? = null
    private var transportFailure: String? = null

    fun observation(target: ComposerCatalogTarget): RuntimeModelCatalog? = shown.takeIf { this.target == target }
    fun planningObservation(target: ComposerCatalogTarget): RuntimeModelCatalog? =
        if (this.target == target && transportFailure != null) retainRuntimeModelObservation(shown) else observation(target)
    fun models(target: ComposerCatalogTarget): List<RuntimeModel>? = observation(target)?.lastGood?.models
    fun loading(target: ComposerCatalogTarget): Boolean = transportFailure == null && observation(target)?.attempt != null
    fun failure(target: ComposerCatalogTarget): String? = if (this.target == target) {
        transportFailure ?: observation(target)?.failure?.cause?.message
    } else null
    fun staleNote(target: ComposerCatalogTarget): String? = if (this.target == target && transportFailure != null) transportFailure else observation(target).catalogCaption()

    fun invalidateModels() {
        generation++
        read?.cancel()
        read = null
        pendingMode = null
        target = null
        shown = null
        transportFailure = null
    }

    fun load(
        target: ComposerCatalogTarget,
        currentRequest: () -> ComposerCatalogTarget,
        mode: RuntimeModelReadMode = RuntimeModelReadMode.AUTOMATIC,
        changed: () -> Unit,
    ) {
        if (this.target != target) {
            invalidateModels()
            this.target = target
        } else if (read?.isActive == true) {
            if (mode == RuntimeModelReadMode.REFRESH ||
                mode == RuntimeModelReadMode.OBSERVE && pendingMode != RuntimeModelReadMode.REFRESH) pendingMode = mode
            return
        }
        val requestedGeneration = generation
        read = scope.launch {
            try {
                val observation = fetch(target, mode)
                if (requestedGeneration == generation && target == currentRequest() && target == this@ComposerModelCatalog.target) {
                    shown = observation
                    transportFailure = null
                    changed()
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (requestedGeneration == generation && target == currentRequest() && target == this@ComposerModelCatalog.target) {
                    transportFailure = error.describe()
                    changed()
                }
            } finally {
                if (requestedGeneration == generation && target == this@ComposerModelCatalog.target) {
                    val pending = pendingMode
                    pendingMode = null
                    read = null
                    if (pending != null && target == currentRequest()) load(target, currentRequest, pending, changed)
                }
            }
        }
    }

    fun refresh(currentRequest: () -> ComposerCatalogTarget, changed: () -> Unit) {
        val current = currentRequest()
        if (target == current) load(current, currentRequest, RuntimeModelReadMode.OBSERVE, changed)
    }
}

/** Display only. The observation itself is passed to the Rust execution planner. */
internal fun RuntimeModelCatalog?.catalogCaption(): String? {
    val known = this?.lastGood
    val issue = this?.failure
    return when {
        this?.attempt != null -> L10n.text("正在读取模型…")
        issue != null -> {
            val reason = L10n.diagnostic(issue.cause.message)
            if (known != null) {
                val time = java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM, java.text.DateFormat.SHORT)
                    .format(java.util.Date(known.observedAtMs))
                L10n.text("{0}：{1}", L10n.text("上次更新于 {0}，刷新失败", time), reason)
            } else reason
        }
        known == null -> L10n.text("尚未读取模型目录")
        !known.fresh -> L10n.text("显示上次读取的模型")
        known.models.isEmpty() -> L10n.text("代理未提供可选模型。")
        else -> null
    }
}

internal fun TurnExecutionState.showing(catalog: ComposerModelCatalog, target: ComposerCatalogTarget) = copy(
    modelObservation = catalog.observation(target),
    catalogModels = catalog.models(target).orEmpty(),
    loadingModelCatalog = catalog.loading(target),
    modelCatalogFailure = catalog.failure(target),
    modelCatalogNote = catalog.staleNote(target),
)
