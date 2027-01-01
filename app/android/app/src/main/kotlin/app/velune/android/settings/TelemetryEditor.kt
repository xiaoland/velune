package app.velune.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.velune.bindings.remote.DeviceContact
import app.velune.bindings.remote.DeviceMember
import app.velune.bindings.telemetry.*
import java.util.UUID
import kotlin.coroutines.EmptyCoroutineContext
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext

internal fun telemetryTargets(members: List<DeviceMember>, contacts: List<DeviceContact>): Map<String, String> {
    val names = members.associate { it.peerId to it.name }
    val labels = names + ("" to L10n.text("本机"))
    val paused = contacts.filter { it.paused }.mapTo(mutableSetOf()) { it.peerId }
    return names.filterKeys { it !in paused }.mapValues { (peer, name) ->
        deviceLabel(peer, name, contacts, labels).text
    }
}

internal data class TelemetryHeader(
    val id: String = UUID.randomUUID().toString(),
    val name: String = "authorization",
    val value: String = "",
)

internal data class TelemetryForm(
    val preference: TelemetryPreference,
    val endpoint: String,
    val ratio: Double,
    val headers: List<TelemetryHeader>,
) {
    constructor(saved: TelemetrySettings) : this(
        saved.preference, saved.profile?.endpoint.orEmpty(), saved.profile?.sampleRatio ?: 1.0,
        saved.profile?.headers?.toSortedMap()?.map { TelemetryHeader(name = it.key, value = it.value) }.orEmpty(),
    )

    fun profile(): TelemetryProfile? {
        if (endpoint.isBlank()) {
            require(headers.isEmpty()) { L10n.text("请填写接收地址，或移除认证字段后再保存") }
            require(preference != TelemetryPreference.ON) { L10n.text("启用遥测需要接收端配置") }
            return null
        }
        require(headers.map { it.name }.distinct().size == headers.size) { L10n.text("认证字段名称不能重复") }
        return TelemetryProfile(endpoint.trim(), headers.associate { it.name to it.value }, ratio)
    }
}

internal enum class TelemetryAction { Edit, Push, Pull }

// Keep the exact destination revision shown to the user, even when a newer status arrives.
internal class TelemetryChange(
    val action: TelemetryAction,
    val destination: TelemetrySettings,
    val preference: TelemetryPreference,
    val profile: TelemetryProfile?,
    val sourceRevision: ULong? = null,
) {
    companion object {
        fun transfer(action: TelemetryAction, local: TelemetrySettings, remote: TelemetrySettings): TelemetryChange {
            val push = action == TelemetryAction.Push
            val source = if (push) local else remote
            val profile = checkNotNull(source.profile) {
                if (push) L10n.text("请先在本机保存遥测配置。") else L10n.text("来源设备尚未保存遥测配置")
            }
            return TelemetryChange(action, if (push) remote else local, local.preference, profile, source.revision)
        }
    }

    fun verifySource(current: TelemetrySettings) {
        check(current.revision == sourceRevision) { L10n.text("遥测配置已改变，请重新读取后保存") }
    }
}

internal class TelemetryEditor(
    private val hub: DeviceHub,
    private val scope: CoroutineScope,
    val peer: String?,
) {
    var saved by mutableStateOf<TelemetrySettings?>(null)
        private set
    private var original by mutableStateOf<TelemetryForm?>(null)
    var form by mutableStateOf<TelemetryForm?>(null)
        private set
    val dirty get() = form != original
    var status by mutableStateOf<TelemetrySnapshot?>(null)
        private set
    val stale get() = (status?.revision ?: 0uL) > (saved?.revision ?: 0uL)
    var busy by mutableStateOf(false)
        private set
    var busyAction by mutableStateOf<String?>(null)
        private set
    var feedback by mutableStateOf<String?>(null)
        private set
    var failure by mutableStateOf<String?>(null)
        private set
    var confirmation by mutableStateOf<TelemetryChange?>(null)
        private set

    private fun fill(settings: TelemetrySettings) {
        saved = settings
        original = TelemetryForm(settings)
        form = original
    }

    fun edit(value: TelemetryForm) {
        form = value
        feedback = null
        failure = null
    }

    private fun perform(action: String?, body: suspend () -> Unit) {
        if (busy) return
        busy = true
        busyAction = action
        feedback = null
        failure = null
        scope.launch {
            try {
                body()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                failure = error.describe()
            } finally {
                busyAction = null
                busy = false
            }
        }
    }

    private suspend fun localSettings() = withContext(Dispatchers.IO) { hub.telemetry().binding.savedSettings() }

    fun reload(manual: Boolean = false) = perform(if (manual) "reload" else null) {
        fill(if (peer == null) localSettings() else hub.perform { it.readTelemetrySettings(peer) })
        if (manual) feedback = L10n.text("已重新读取")
    }

    suspend fun observeLocalStatus() {
        val observer = try { hub.telemetry().binding.observeStatus() }
        catch (error: Exception) { failure = error.describe(); return }
        try {
            while (true) {
                val next = suspendCancellableCoroutine<TelemetrySnapshot> { continuation ->
                    continuation.invokeOnCancellation { observer.cancel() }
                    Dispatchers.IO.dispatch(EmptyCoroutineContext) {
                        try { continuation.resume(observer.nextChange()) }
                        catch (error: Exception) { continuation.resumeWithException(error) }
                    }
                }
                status = next
                if (stale && !dirty && !busy) reload()
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            failure = error.describe()
        } finally {
            observer.close()
        }
    }

    fun transfer(action: TelemetryAction) = perform(if (action == TelemetryAction.Push) "push" else "pull") {
        confirmation = TelemetryChange.transfer(action, localSettings(), checkNotNull(saved))
    }

    fun save() = perform("save") {
        val draft = checkNotNull(form)
        val change = TelemetryChange(TelemetryAction.Edit, checkNotNull(saved), draft.preference, draft.profile())
        if (peer == null) write(change) else confirmation = change
    }

    fun cancel() { confirmation = null }

    fun confirm() {
        val change = confirmation ?: return
        confirmation = null
        perform("write") { write(change) }
    }

    private suspend fun write(change: TelemetryChange) {
        val expected = change.destination.revision
        val pull = change.action == TelemetryAction.Pull
        val updated = if (peer != null && !pull) {
            if (change.action == TelemetryAction.Push) change.verifySource(localSettings())
            hub.perform { it.updateTelemetrySettings(peer, expected, change.preference, change.profile) }
        } else {
            if (pull) change.verifySource(hub.perform { it.readTelemetrySettings(checkNotNull(peer)) })
            withContext(Dispatchers.IO) {
                val owner = hub.telemetry()
                try {
                    owner.save(expected, change.preference, change.profile)
                } catch (error: ClientTelemetry.ActivationFailed) {
                    owner.binding.savedSettings().also {
                        check(it.revision == error.revision) { L10n.text("遥测配置已改变，请重新读取后保存") }
                    }
                }
            }
        }
        if (!pull) fill(updated)
        feedback = when {
            !updated.applied && pull -> L10n.text("已复制到本机，尚未生效。")
            !updated.applied -> L10n.text("已保存，尚未应用")
            pull -> L10n.text("已复制到本机，开关保持不变。")
            else -> L10n.text("已保存并生效")
        }
    }

    fun sendTest() = perform("send-test") {
        val profile = checkNotNull(checkNotNull(form).profile()) { L10n.text("请填写接收地址") }
        val result = withContext(Dispatchers.IO) { hub.telemetry().binding.sendTest(profile) }
        feedback = L10n.text("追踪：{0}\n日志：{1}\n指标：{2}", testResult(result.traces), testResult(result.logs), testResult(result.metrics))
    }
}

private fun testResult(value: String): String = when (value) {
    "accepted" -> L10n.text("接收端已接受")
    "partially_rejected" -> L10n.text("部分拒绝")
    "unauthenticated", "permission_denied" -> L10n.text("认证被拒绝")
    "timeout" -> L10n.text("超时")
    "unavailable" -> L10n.text("无法连接")
    else -> L10n.text("被拒绝")
}
