package app.velune.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.velune.bindings.remote.CredentialEdit
import app.velune.bindings.remote.NetworkState
import app.velune.bindings.remote.RelayConfig
import app.velune.bindings.remote.RelayCredentialEdit
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

data class RelayAccessDraft(
    val id: String = UUID.randomUUID().toString(),
    val url: String = "",
    val configured: Boolean = false,
    val token: String = "",
    val remove: Boolean = false,
) {
    internal fun edit(): RelayCredentialEdit? {
        if (remove && !configured) return null
        val address = url.trim()
        require(address.isNotEmpty()) { L10n.text("请填写认证服务地址，或移除空白凭据") }
        val change = when {
            remove -> CredentialEdit.Remove
            token.isNotEmpty() -> CredentialEdit.Set(token)
            configured -> CredentialEdit.Keep
            else -> throw IllegalArgumentException(L10n.text("请填写新凭据的 Bearer 令牌，或移除该条目"))
        }
        return RelayCredentialEdit(address, change)
    }
}

internal class RemoteNetworkEditor(private val hub: DeviceHub, private val scope: CoroutineScope) {
    var loaded by mutableStateOf<NetworkState?>(null)
        private set
    var relay by mutableStateOf("")
        private set
    var credentials by mutableStateOf(emptyList<RelayAccessDraft>())
        private set
    var busy by mutableStateOf(false)
        private set
    var busyAction by mutableStateOf<String?>(null)
        private set
    var failure by mutableStateOf<String?>(null)
        private set

    private fun fill(state: NetworkState) {
        loaded = state
        credentials = state.saved?.credentials.orEmpty().map { RelayAccessDraft(url = it.url, configured = it.configured) }
    }

    private fun perform(action: String?, body: suspend () -> Unit) {
        if (busy) return
        busy = true
        busyAction = action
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

    fun editRelay(value: String) {
        relay = value
        failure = null
    }

    fun addRelay() = perform("add-relay") {
        val state = checkNotNull(loaded)
        val value = relay.trim()
        require(value.isNotEmpty()) { L10n.text("请填写中继地址") }
        require(state.relayCandidates.none { it.url.trimEnd('/') == value.trimEnd('/') }) { L10n.text("这台中继已经在列表中") }
        updateRelay { it.copy(urls = it.urls + value) }
        relay = ""
    }

    fun removeRelay(url: String) = perform("remove-relay:$url") {
        updateRelay { it.copy(urls = it.urls.filterNot { candidate -> candidate == url }) }
    }

    fun setBuiltIn(enabled: Boolean) = perform("set-built-in") { updateRelay { it.copy(builtIn = enabled) } }

    private suspend fun updateRelay(change: (RelayConfig) -> RelayConfig) {
        val saved = checkNotNull(checkNotNull(loaded).saved)
        val edits = saved.credentials.filter { it.configured }.map { RelayCredentialEdit(it.url, CredentialEdit.Keep) }
        // This operation keeps the saved credentials. The separate credential form can have unsaved edits.
        loaded = hub.perform { it.applyRelaySettings(saved.revision, change(saved.relay), edits) }
    }

    fun addCredential() {
        if (credentials.size < 64) credentials = credentials + RelayAccessDraft()
    }

    fun updateCredential(id: String, transform: (RelayAccessDraft) -> RelayAccessDraft) {
        credentials = credentials.map { if (it.id == id) transform(it) else it }
    }

    fun dropCredential(id: String) { credentials = credentials.filterNot { it.id == id } }

    fun discardCredentials() {
        loaded?.let(::fill)
        failure = null
    }

    fun saveCredentials() = perform("save-credentials") {
        val saved = checkNotNull(checkNotNull(loaded).saved)
        val edits = credentials.mapNotNull(RelayAccessDraft::edit)
        fill(hub.perform { it.applyRelaySettings(saved.revision, saved.relay, edits) })
    }

    fun retry() = perform("retry-network") {
        val result = hub.perform { it.retryNetwork() }
        if (loaded == null) fill(result)
    }
    fun reload(manual: Boolean = false) = perform(if (manual) "reload-network" else null) { fill(hub.perform { it.readNetworkState() }) }
    fun close() { credentials = emptyList() }
}
