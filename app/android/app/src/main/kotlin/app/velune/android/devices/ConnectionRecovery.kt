package app.velune.android

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.velune.bindings.BindingException
import app.velune.bindings.application.FailureClass
import kotlinx.coroutines.delay

internal const val SHOW_RECOVERY_AFTER_MS = 1_000L
private const val SHOW_DISCONNECTED_AFTER_MS = 6_000L

internal val Throwable.remoteCode: String?
    get() = (this as? BindingException.Diagnostic)?.takeIf { it.phase == "remote" }?.code

private fun Throwable.readFailure(code: String): Boolean =
    remoteCode == code && (this as? BindingException.Diagnostic)?.failureClass != FailureClass.OUTCOME_UNKNOWN

private fun Throwable.connectionLost() = readFailure("unavailable") || readFailure("closed")

internal fun Throwable.isInterruptedRead() = connectionLost() || readFailure("timeout")

internal fun Throwable.isHistoryReadPending() = (this as? BindingException.Diagnostic)?.code == "history_read_pending"

data class RemoteAccessBlock(private val source: String) {
    val label: String get() = L10n.diagnostic(source)

    companion object {
        val AUTHORIZATION = RemoteAccessBlock("设备未获授权或授权已撤销")
    }
}

internal fun remoteAccessBlock(code: String?, detail: String? = null): RemoteAccessBlock? = when (code) {
    "unauthorized" -> detail?.let(::RemoteAccessBlock) ?: RemoteAccessBlock.AUTHORIZATION
    "peer_mismatch" -> RemoteAccessBlock(detail ?: "对端身份与已配对的设备不符")
    "ingress_disabled" -> RemoteAccessBlock(detail ?: "对端已关闭远程控制，请在该设备的设备设置中打开后重试")
    "incompatible_version", "application_wire_mismatch" ->
        RemoteAccessBlock(detail ?: "两端远控版本不兼容")
    else -> null
}

internal fun remoteAccessBlock(error: Throwable): RemoteAccessBlock? =
    remoteAccessBlock(error.remoteCode, (error as? BindingException.Diagnostic)?.detail)

internal suspend fun <T> retryTransientRead(read: suspend () -> T): T =
    try {
        read()
    } catch (error: BindingException) {
        if (!error.connectionLost() && !error.isHistoryReadPending()) throw error
        delay(450)
        read()
    }

@Composable
internal fun rememberedAccessBlock(peer: String, connected: Boolean, reported: RemoteAccessBlock?): RemoteAccessBlock? {
    var previous by remember(peer) { mutableStateOf<RemoteAccessBlock?>(null) }
    SideEffect {
        if (reported != null || connected) previous = reported
    }
    return reported ?: previous.takeUnless { connected }
}

@Composable
internal fun recoveryNotice(peer: String, recovering: Boolean): DeviceStatus? {
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateFlow.collectAsState()
    val waiting = recovering && lifecycle.isAtLeast(Lifecycle.State.STARTED)
    var notice by remember(peer, waiting) { mutableStateOf<DeviceStatus?>(null) }
    LaunchedEffect(peer, waiting) {
        if (!waiting) return@LaunchedEffect
        delay(SHOW_RECOVERY_AFTER_MS)
        notice = DeviceStatus(L10n.text("正在重新连接"), Tone.Neutral)
        delay(SHOW_DISCONNECTED_AFTER_MS - SHOW_RECOVERY_AFTER_MS)
        notice = DeviceStatus(L10n.text("暂时无法连接设备"), Tone.Attention)
    }
    return notice
}
