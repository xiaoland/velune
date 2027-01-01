package app.velune.android

import app.velune.bindings.application.FailureClass
import app.velune.bindings.BindingException
import app.velune.bindings.application.SchedulePattern
import app.velune.bindings.application.ScheduledRun
import app.velune.bindings.application.ScheduledTask
import app.velune.bindings.application.ScheduledTasksOperation
import app.velune.bindings.application.ScheduledTasksState
import app.velune.bindings.application.ScheduledTaskStatus
import app.velune.bindings.remote.ControllerPhase
import app.velune.bindings.remote.RemoteServiceSnapshot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

internal data class ScheduledDeviceConnection(
    val peer: String,
    val name: String,
    val onlineEpoch: ULong?,
)

internal data class ScheduledTaskKey(val peer: String, val id: String)
internal data class ScheduledRule(val rrule: String, val timeZone: String)
internal val ScheduledTask.rule get() = ScheduledRule(rrule, timeZone)

internal sealed interface ScheduledChange {
    data class Enabled(val value: Boolean) : ScheduledChange
    data object Run : ScheduledChange
}

internal data class ScheduledDevice(
    val connection: ScheduledDeviceConnection,
    val snapshot: ScheduledTasksState? = null,
    val confirmedEpoch: ULong? = null,
    val loading: Boolean = false,
    val failure: String? = null,
    val changes: Map<String, ScheduledChange> = emptyMap(),
    val patterns: Map<ScheduledRule, SchedulePattern> = emptyMap(),
) {
    val connected get() = connection.onlineEpoch != null
    val listedNow get() = connected && connection.onlineEpoch == confirmedEpoch
    val tasks get() = snapshot?.tasks.orEmpty().sortedWith(
        compareBy(String.CASE_INSENSITIVE_ORDER, ScheduledTask::name).thenBy(ScheduledTask::id),
    )

    fun runs(taskId: String): List<ScheduledRun> = snapshot?.runs.orEmpty().filter { it.taskId == taskId }
        .sortedWith(compareByDescending(ScheduledRun::dueAtUnixMs).thenByDescending(ScheduledRun::id))

    fun checked(task: ScheduledTask): Boolean =
        (changes[task.id] as? ScheduledChange.Enabled)?.value ?: (task.status == ScheduledTaskStatus.ACTIVE)

    fun enableIssue(task: ScheduledTask): String? =
        if (task.status == ScheduledTaskStatus.ACTIVE) null
        else snapshot?.availability?.firstOrNull { it.taskId == task.id }?.enableIssue?.let(L10n::diagnostic)

    fun canToggle(task: ScheduledTask): Boolean = listedNow && task.id !in changes && enableIssue(task) == null

    fun runIssue(task: ScheduledTask): String? = when {
        !connected -> L10n.text("设备离线")
        !listedNow -> failure ?: L10n.text("正在读取任务")
        changes[task.id] == ScheduledChange.Run -> L10n.text("正在请求运行")
        task.id in changes -> L10n.text("正在更新任务状态")
        else -> snapshot?.availability?.firstOrNull { it.taskId == task.id }?.runIssue?.let(L10n::diagnostic)
    }

    fun withSnapshot(value: ScheduledTasksState) = copy(
        snapshot = value, failure = null,
        patterns = patterns.filterKeys(value.tasks.mapTo(mutableSetOf(), ScheduledTask::rule)::contains),
    )
}

internal fun scheduledGroups(devices: Collection<ScheduledDevice>): List<ScheduledDevice> =
    devices.sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER) { device: ScheduledDevice -> device.connection.name }
            .thenBy { it.connection.peer })

internal val ScheduledTasksOperation.isPreviewOrList: Boolean
    get() = when (this) {
        ScheduledTasksOperation.List, is ScheduledTasksOperation.PreviewSchedule,
        is ScheduledTasksOperation.PreviewImport -> true
        is ScheduledTasksOperation.Save, is ScheduledTasksOperation.SetEnabled, is ScheduledTasksOperation.Delete,
        is ScheduledTasksOperation.RunNow, is ScheduledTasksOperation.Import, is ScheduledTasksOperation.ConfirmHandover -> false
    }

internal class ScheduledTasksModel(
    private val scope: CoroutineScope,
    private val request: suspend (String, ScheduledTasksOperation) -> ScheduledTasksState,
) {
    private val groups = MutableStateFlow<Map<String, ScheduledDevice>>(emptyMap())
    val devices = groups.asStateFlow()
    private val gates = mutableMapOf<String, Mutex>()
    private val errors = Channel<String>(Channel.BUFFERED)
    val notices = errors.receiveAsFlow()

    constructor(hub: DeviceHub, scope: CoroutineScope) : this(scope, { peer, operation ->
        if (operation.isPreviewOrList) hub.requests.read(peer, NativeOperation.READ) { it.scheduledTasks(operation) }
        else hub.requests.call(peer, NativeOperation.WRITE) { it.scheduledTasks(operation) }
    }) {
        updateConnections(scheduledDeviceConnections(hub.state.value, hub.offline.value))
        scope.launch {
            combine(hub.state, hub.offline, ::scheduledDeviceConnections).collect(::updateConnections)
        }
    }

    fun updateConnections(connections: List<ScheduledDeviceConnection>) {
        val old = groups.value
        groups.value = connections.associate { connection ->
            val previous = old[connection.peer]
            connection.peer to if (previous == null) ScheduledDevice(connection) else previous.copy(
                connection = connection,
                confirmedEpoch = previous.confirmedEpoch?.takeIf { it == connection.onlineEpoch },
                failure = previous.failure?.takeIf { previous.connection.onlineEpoch == connection.onlineEpoch },
            )
        }
        for (connection in connections) {
            if (connection.onlineEpoch != null && old[connection.peer]?.connection?.onlineEpoch != connection.onlineEpoch) {
                scope.launch { refresh(connection.peer) }
            }
        }
    }

    suspend fun refresh() = coroutineScope {
        groups.value.values.filter { it.connected && !it.loading }.forEach { group -> launch { refresh(group.connection.peer) } }
    }

    suspend fun refresh(peer: String) = gate(peer).withLock {
        val group = groups.value[peer] ?: return@withLock
        val epoch = group.connection.onlineEpoch ?: return@withLock
        update(peer) { it.copy(loading = true) }
        try {
            val snapshot = request(peer, ScheduledTasksOperation.List)
            update(peer) {
                if (it.connection.onlineEpoch != epoch) it else it.withSnapshot(snapshot).copy(confirmedEpoch = epoch)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            update(peer) {
                if (it.connection.onlineEpoch != epoch) it else it.copy(
                    failure = L10n.text("无法读取定时任务：{value}", error.describe()),
                )
            }
        } finally {
            update(peer) { it.copy(loading = false) }
        }
    }

    suspend fun readPattern(key: ScheduledTaskKey, rule: ScheduledRule): Boolean {
        val group = groups.value[key.peer] ?: return false
        if (rule in group.patterns) return true
        if (!group.connected) return false
        val pattern = try {
            request(key.peer, ScheduledTasksOperation.PreviewSchedule(rule.rrule, rule.timeZone, null)).schedulePreview?.pattern
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        } ?: return false
        update(key.peer) {
            if (it.snapshot?.tasks.orEmpty().any { task -> task.rule == rule }) {
                it.copy(patterns = it.patterns + (rule to pattern))
            } else it
        }
        return true
    }

    fun setEnabled(key: ScheduledTaskKey, enabled: Boolean) = change(key, ScheduledChange.Enabled(enabled))
    fun runOnce(key: ScheduledTaskKey) = change(key, ScheduledChange.Run)

    private fun change(key: ScheduledTaskKey, change: ScheduledChange) {
        val group = groups.value[key.peer] ?: return
        val task = group.snapshot?.tasks?.firstOrNull { it.id == key.id } ?: return
        val operation = when (change) {
            is ScheduledChange.Enabled -> {
                if (!group.canToggle(task) || group.checked(task) == change.value) return
                ScheduledTasksOperation.SetEnabled(task.id, task.revision, change.value)
            }
            ScheduledChange.Run -> {
                if (group.runIssue(task) != null) return
                ScheduledTasksOperation.RunNow(task.id, task.revision)
            }
        }
        update(key.peer) { it.copy(changes = it.changes + (key.id to change)) }
        scope.launch {
            var error: String? = null
            var refreshAfterFailure = false
            try {
                gate(key.peer).withLock {
                    val current = groups.value[key.peer]
                    check(current?.listedNow == true && current.confirmedEpoch == group.confirmedEpoch) { L10n.text("设备连接已变化，请刷新任务") }
                    val snapshot = request(key.peer, operation)
                    update(key.peer) { if (it.confirmedEpoch == group.confirmedEpoch) it.withSnapshot(snapshot) else it }
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                val action = when (change) {
                    is ScheduledChange.Enabled -> if (change.value) L10n.text("启用") else L10n.text("暂停")
                    ScheduledChange.Run -> L10n.text("运行")
                }
                val failureClass = (failure as? BindingException.Diagnostic)?.failureClass
                error = if (failureClass == FailureClass.OUTCOME_UNKNOWN) {
                    L10n.text("{value}结果待确认，请刷新定时任务核对。", action)
                } else {
                    L10n.text("无法{0}「{1}」：{2}", action, task.name, failure.describe())
                }
                refreshAfterFailure = failureClass == FailureClass.STALE || failureClass == FailureClass.OUTCOME_UNKNOWN
            } finally {
                update(key.peer) {
                    it.copy(
                        changes = it.changes - key.id,
                        confirmedEpoch = if (refreshAfterFailure) null else it.confirmedEpoch,
                    )
                }
            }
            error?.let { errors.trySend(it) }
            if (refreshAfterFailure) refresh(key.peer)
        }
    }

    private fun gate(peer: String) = gates.getOrPut(peer) { Mutex() }

    private inline fun update(peer: String, transform: (ScheduledDevice) -> ScheduledDevice) {
        groups.update { all -> all[peer]?.let { all + (peer to transform(it)) } ?: all }
    }
}

private fun scheduledDeviceConnections(snapshot: RemoteServiceSnapshot?, offline: Boolean): List<ScheduledDeviceConnection> {
    val connected = snapshot?.controllers.orEmpty().filter { it.phase == ControllerPhase.CONNECTED }.associateBy { it.peerId }
    return snapshot?.conversationContacts().orEmpty().map { contact ->
        ScheduledDeviceConnection(
            contact.peerId, deviceLabel(contact.peerId, contact.name, snapshot?.contacts.orEmpty()).text,
            connected[contact.peerId]?.connectionEpoch?.takeUnless { offline },
        )
    }
}
