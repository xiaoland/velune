package app.velune.android

import app.velune.bindings.conversation.BackgroundTaskList
import app.velune.bindings.conversation.BackgroundTaskOutput
import app.velune.bindings.conversation.BackgroundTaskOutputStatus
import app.velune.bindings.conversation.BackgroundTaskStatus
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import app.velune.bindings.application.DataTopic
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull

data class BackgroundTasksState(
    val list: BackgroundTaskList? = null,
    val outputs: Map<String, BackgroundTaskOutput> = emptyMap(),
    val outputFailures: Map<String, String> = emptyMap(),
    val loading: Boolean = false,
    val refreshing: Boolean = false,
    val failure: String? = null,
    val loadingOutputs: Set<String> = emptySet(),
    val stoppingIds: Set<String> = emptySet(),
) {
    val activeCount: Int get() = list?.takeIf { it.live }?.tasks.orEmpty().count { it.status.isActive }
}

internal val BackgroundTaskStatus.isActive: Boolean
    get() = this == BackgroundTaskStatus.RUNNING || this == BackgroundTaskStatus.STOPPING

internal class ConversationBackgroundTasks(
    private val hub: DeviceHub,
    private val peer: String,
    private val scope: CoroutineScope,
    private val target: () -> Pair<String, String>?,
    private val readState: () -> BackgroundTasksState,
    private val updateState: ((BackgroundTasksState) -> BackgroundTasksState) -> Unit,
) {
    private val listLock = Mutex()

    suspend fun follow() {
        hub.requests.dataChanges(peer, DataTopic.BACKGROUND_TASKS).collect {
            readBackgroundTasks()
        }
    }

    fun onTranscriptChanged(runtimeChanged: Boolean, turnFinished: Boolean, refreshing: Boolean) {
        when {
            runtimeChanged -> {
                updateState { it.copy(list = null, outputs = emptyMap(), outputFailures = emptyMap(), failure = null) }
                refresh(manual = false)
            }
            turnFinished && !refreshing -> refresh(manual = false)
        }
    }

    fun refresh(manual: Boolean = true) {
        if (manual) updateState { it.copy(refreshing = true, failure = null) }
        scope.launch {
            try {
                readBackgroundTasks()
            } finally {
                if (manual) updateState { it.copy(refreshing = false) }
            }
        }
    }

    private suspend fun readBackgroundTasks() {
        val requested = target() ?: return
        val (runtime, id) = requested
        listLock.withLock {
            if (target() != requested) return@withLock
            updateState { it.copy(loading = true, failure = null) }
            try {
                val list = hub.requests.call(peer, NativeOperation.CONVERSATION_READ, id) { it.backgroundTasks(runtime, id) }
                if (target() == requested) applyBackgroundTasks(list)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (target() == requested) {
                    updateState { it.copy(failure = L10n.text("无法刷新后台任务：{value}", error.describe())) }
                }
            } finally {
                updateState { it.copy(loading = false) }
            }
        }
    }

    private fun applyBackgroundTasks(list: BackgroundTaskList) {
        val taskIds = list.tasks.mapTo(mutableSetOf()) { it.id }
        updateState { state ->
            state.copy(
                list = list,
                outputs = state.outputs.filterKeys { it in taskIds },
                outputFailures = state.outputFailures.filterKeys { it in taskIds },
            )
        }
    }

    fun loadOutput(taskId: String) {
        val requested = target() ?: return
        val (runtime, id) = requested
        val current = readState()
        if (taskId in current.loadingOutputs ||
            current.list?.takeIf { it.live }?.tasks?.none { it.id == taskId && it.canReadOutput } != false
        ) return
        updateState {
            it.copy(
                loadingOutputs = it.loadingOutputs + taskId,
                outputFailures = it.outputFailures - taskId,
            )
        }
        scope.launch {
            try {
                var request: String? = null
                val observed = withTimeoutOrNull(20_000) {
                    hub.requests.dataChanges(peer, setOf(DataTopic.BACKGROUND_TASKS, DataTopic.BACKGROUND_OUTPUT)).first {
                        if (target() != requested) return@first true
                        val output = hub.requests.call(peer, NativeOperation.CONVERSATION_READ, id) {
                            it.backgroundTaskOutput(runtime, id, taskId, request)
                        }
                        if (target() != requested) return@first true
                        updateState { it.copy(outputs = it.outputs + (taskId to output)) }
                        request = output.requestId
                        output.status != BackgroundTaskOutputStatus.CHECKING
                    }
                }
                if (observed == null && target() == requested) {
                    updateState { it.copy(outputFailures = it.outputFailures + (taskId to L10n.text("任务输出读取超时，可以重试。"))) }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (target() == requested) {
                    updateState {
                        it.copy(outputFailures = it.outputFailures + (taskId to L10n.text("无法读取任务输出：{value}", error.describe())))
                    }
                }
            } finally {
                updateState { it.copy(loadingOutputs = it.loadingOutputs - taskId) }
            }
        }
    }

    fun stop(taskId: String) {
        val requested = target() ?: return
        val (runtime, id) = requested
        val current = readState()
        if (taskId in current.stoppingIds ||
            current.list?.takeIf { it.live }?.tasks?.none { it.id == taskId && it.canStop } != false
        ) return
        updateState { it.copy(stoppingIds = it.stoppingIds + taskId, failure = null) }
        scope.launch {
            try {
                listLock.withLock {
                    if (target() != requested) return@withLock
                    val list = hub.requests.call(peer, NativeOperation.CANCEL, id, "background:$runtime:$taskId") {
                        it.stopBackgroundTask(runtime, id, taskId)
                    }
                    if (target() == requested) applyBackgroundTasks(list)
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (target() == requested) {
                    updateState { it.copy(failure = L10n.text("无法停止后台任务：{value}", error.describe())) }
                }
            } finally {
                updateState { it.copy(stoppingIds = it.stoppingIds - taskId) }
            }
        }
    }
}
