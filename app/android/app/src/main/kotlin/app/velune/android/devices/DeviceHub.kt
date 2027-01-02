package app.velune.android

import android.content.Context
import android.content.pm.ApplicationInfo
import android.os.Build
import android.provider.Settings
import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerInputOperation
import app.velune.bindings.application.ComposerTarget
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.normalizeComposerTargetChoices
import app.velune.bindings.application.FailureClass
import app.velune.bindings.remote.DiscoveryConfig
import app.velune.bindings.BindingException
import app.velune.bindings.EditedTarget
import app.velune.bindings.BindingPairingOfferInfo
import app.velune.bindings.remote.PairingPhase
import app.velune.bindings.remote.PairingStatus
import app.velune.bindings.remote.RelayConfig
import app.velune.bindings.BindingRemoteOptions
import app.velune.bindings.remote.PathPolicy
import app.velune.bindings.remote.RemoteServiceSnapshot
import app.velune.bindings.remote.ControllerPhase
import app.velune.bindings.VeluneRemoteEndpoint
import app.velune.bindings.decodeRemoteOffer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File

internal fun PairingStatus.currentIn(outgoing: List<PairingStatus>): PairingStatus? =
    outgoing.firstOrNull { it.peerId == peerId && it.attemptId == attemptId }

internal data class PendingEditedTarget(val target: EditedTarget, val problem: ProblemAttempt?, var staged: Boolean = false)

internal data class ConversationConnectionId(val endpoint: Long, val epoch: ULong)

internal fun DeviceHub.conversationConnectionId(peer: String): ConversationConnectionId? {
    val snapshot = state.value ?: return null
    if (snapshot.conversationContacts().none { it.peerId == peer }) return null
    val controller = snapshot.controllers.firstOrNull { it.peerId == peer && it.phase == ControllerPhase.CONNECTED }
        ?: return null
    return ConversationConnectionId(endpointGeneration ?: return null, controller.connectionEpoch)
}

class DeviceHub(private val context: Context) {
    @Volatile private var telemetryOwner: ClientTelemetry? = null
    internal val drafts = ComposerPreferences(context)
    fun telemetry(): ClientTelemetry = checkNotNull(telemetryOwner) { L10n.text("遥测设置尚未就绪") }
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    val problems = AndroidProblems(scope) { peer ->
        state.value?.conversationContacts()?.firstOrNull { it.peerId == peer }?.name?.takeIf(String::isNotBlank) ?: peer
    }
    internal val pendingEditedTargets = mutableMapOf<Pair<String, String>, PendingEditedTarget>()
    internal fun stageEditedTarget(peer: String, conversation: String?, owner: String): EditedTarget? {
        val pending = pendingEditedTargets[peer to (conversation ?: return null)] ?: return null
        if (pending.staged || pending.target.choices.runtimeOwnerId != owner) return null
        pending.staged = true
        return pending.target
    }

    internal suspend fun settleEditedTarget(peer: String, conversation: String?, observed: ComposerTarget) {
        val key = peer to (conversation ?: return)
        val pending = pendingEditedTargets[key] ?: return
        settleEditedTarget(key, pending, observed)
    }

    private suspend fun settleEditedTarget(key: Pair<String, String>, pending: PendingEditedTarget, observed: ComposerTarget) {
        if (normalizeComposerTargetChoices(observed.choices) != normalizeComposerTargetChoices(pending.target.choices)) return
        pendingEditedTargets.remove(key, pending)
        problems.recover(pending.problem)
    }

    internal suspend fun saveComposerTarget(
        peer: String, conversation: String?, context: ComposerContextKey, baseline: ULong?, choices: ComposerTargetChoices,
    ): ComposerTarget {
        val key = conversation?.let { peer to it }
        val prior = key?.let(pendingEditedTargets::get)?.takeIf {
            normalizeComposerTargetChoices(choices) == normalizeComposerTargetChoices(it.target.choices)
        }
        val operation = ComposerInputOperation.SaveTarget(context, baseline, choices)
        if (key == null || prior == null) {
            return requests.call(peer, NativeOperation.CONVERSATION_WRITE, conversation) {
                it.manageComposerInputs(operation)
            }.state?.targets?.firstOrNull { it.context == context } ?: error(L10n.text("设备没有返回目标配置"))
        }
        val retry = problems.retry(prior.problem)
        val pending = prior.copy(problem = retry)
        if (pendingEditedTargets[key] === prior) pendingEditedTargets[key] = pending
        try {
            val saved = requests.callOwned(peer, NativeOperation.CONVERSATION_WRITE, conversation) {
                it.manageComposerInputs(operation)
            }.state?.targets?.firstOrNull { it.context == context } ?: error(L10n.text("设备没有返回目标配置"))
            settleEditedTarget(key, pending, saved)
            return saved
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            problems.fail(retry, error)
            throw error
        }
    }

    private val _state = MutableStateFlow<RemoteServiceSnapshot?>(null)
    val state: StateFlow<RemoteServiceSnapshot?> = _state.asStateFlow()
    private val _failure = MutableStateFlow<String?>(null)
    val failure: StateFlow<String?> = _failure.asStateFlow()
    private val endpoint = MutableStateFlow<DeviceRequests.ConnectionScope?>(null)
    internal val endpointGeneration: Long? get() = endpoint.value?.generation
    private var generation = 0L
    private var network: NetworkMonitor? = null
    private val _offline = MutableStateFlow(false)
    internal val offline: StateFlow<Boolean> = _offline.asStateFlow()
    private data class Activity(val peers: Set<String> = emptySet(), val foreground: Boolean = false)
    private val activity = MutableStateFlow(Activity())
    internal val forwardingService = MutableStateFlow(false)
    private val visibleActivities = mutableSetOf<MainActivity>()
    private val visibleEndpoint = combine(activity, endpoint) { activity, endpoint ->
        endpoint?.generation?.takeIf { activity.foreground }
    }
    internal val requests = DeviceRequests(scope, offline, visibleEndpoint, problems, ::telemetry, ::opened)

    internal fun startForwardingService() {
        scope.launch {
            val attempt = problems.begin("ui.device.portForward", "启动端口转发", key = "port-forward-service")
            try {
                withContext(Dispatchers.Main) { PortForwardService.start(context) }
                problems.recover(attempt)
            } catch (error: CancellationException) {
                throw error
            } catch (error: RuntimeException) {
                problems.fail(attempt, error)
            }
        }
    }

    fun start() {
        scope.launch {
            var startup: ProblemAttempt? = null
            try {
                val directory = File(context.noBackupFilesDir, "remote").apply { mkdirs() }
                val app = context.applicationContext as VeluneAndroid
                val telemetry = ClientTelemetry(context.noBackupFilesDir, app.telemetryProfile, app.telemetryRunId)
                telemetryOwner = telemetry
                problems.attach(telemetry.binding)
                startup = problems.begin("ui.device.start", "启动远程控制服务", key = "telemetry-start")
                telemetry.start()
                problems.recover(startup)
                launch(Dispatchers.Main) {
                    combine(activity, state, forwardingService) { visible, snapshot, running ->
                        visible.foreground && !snapshot?.portForwards.isNullOrEmpty() && !running
                    }.distinctUntilChanged().collect { required ->
                        if (required) startForwardingService()
                    }
                }
                runRemoteForeground(endpointActivity(activity.map { it.foreground }, forwardingService)) {
                    var attempt = problems.begin("ui.device.start", "启动远程控制服务", key = "remote-endpoint")
                    try {
                        _failure.value = null
                        runEndpoint(directory, telemetry) {
                            problems.recover(attempt)
                            attempt = problems.begin("ui.device.start", "启动远程控制服务", key = "remote-endpoint")
                        }
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        reportEndpointFailure(error, attempt)
                    }
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                reportEndpointFailure(error, startup)
            }
        }
    }

    private suspend fun runEndpoint(directory: File, telemetry: ClientTelemetry, ready: suspend () -> Unit): Unit = coroutineScope {
        logLoad("remote_endpoint_start")
        val opened = VeluneRemoteEndpoint.openWithTelemetry(
            BindingRemoteOptions(
                identityFile = File(directory, "device-identity").absolutePath,
                stateFile = File(directory, "remote-state.json").absolutePath,
                deviceName = deviceName(),
                relay = RelayConfig(builtIn = true, urls = emptyList()),
                discovery = DiscoveryConfig.DevelopmentPublic,
                pathPolicy = PathPolicy.AUTOMATIC,
                bindAddresses = emptyList(),
                requestTimeoutMs = 30_000uL,
            ),
            null,
            telemetry.binding,
        )
        val observer = opened.observeState()
        try {
            if (context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0) {
                opened.startLocalControl(directory.absolutePath)
            }
            _state.value = opened.readState()
            withContext(Dispatchers.Main) { this@coroutineScope.startNetwork(opened) }
            endpoint.value = DeviceRequests.ConnectionScope(opened, ++generation, scope)
            ready()
            logLoad("remote_contacts_available")
            val reports = launch { reportActivity(opened) }
            val observations = launch {
                try {
                    while (isActive) publish(opened, observer.nextChange())
                } catch (error: BindingException.Diagnostic) {
                    if (error.failureClass != FailureClass.CLOSED) throw error
                }
            }
            try {
                awaitCancellation()
            } finally {
                reports.cancel()
                observer.cancel()
                withContext(NonCancellable) { observations.cancelAndJoin() }
            }
        } finally {
            endpoint.value = null
            _state.update { it?.copy(portForwards = emptyList()) }
            withContext(NonCancellable) {
                try {
                    withContext(Dispatchers.Main) {
                        network?.close()
                        network = null
                    }
                    opened.shutdown()
                    logLoad("remote_endpoint_stopped")
                } finally {
                    observer.destroy()
                    opened.destroy()
                }
            }
        }
    }

    private suspend fun reportEndpointFailure(error: Exception, attempt: ProblemAttempt?) {
        _failure.value = L10n.text("远程控制服务无法启动：{value}", error.describe())
        problems.fail(attempt, error)
    }

    private fun CoroutineScope.startNetwork(opened: VeluneRemoteEndpoint) {
        network = NetworkMonitor(
            context,
            report = { snapshot -> launch { runCatching { opened.reportNetworkChange(snapshot) } } },
            onAvailabilityChanged = { available -> publishOffline(!available) },
        ).also { it.start() }
    }

    private fun publishOffline(noNetwork: Boolean) {
        if (_offline.compareAndSet(!noNetwork, noNetwork)) {
            logLoad(if (noNetwork) "android_transport_offline" else "android_transport_available")
        }
    }

    internal fun canSubmitTurn(): Boolean {
        val available = network?.networkAvailableNow() ?: !_offline.value
        publishOffline(!available)
        return available
    }

    private fun deviceName(): String =
        Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() }
            ?: Build.MODEL

    private suspend fun opened(): DeviceRequests.ConnectionScope = endpoint.value ?: checkNotNull(
        withTimeoutOrNull(30_000L) {
            combine(endpoint, _failure) { connection, failure -> connection to failure }
                .first { (connection, failure) -> connection != null || failure != null }.first
        },
    ) { L10n.text("远程控制服务不可用") }

    // A settings action and the observer can finish in either order. An old
    // snapshot must not restart foreground work for a rule that has stopped.
    private fun publish(owner: VeluneRemoteEndpoint, next: RemoteServiceSnapshot) {
        _state.update { current ->
            if (endpoint.value?.endpoint !== owner || (current != null && current.version > next.version)) current
            else next
        }
    }

    suspend fun <T> perform(body: (VeluneRemoteEndpoint) -> T): T = withContext(Dispatchers.IO) {
        val connection = opened()
        val attempt = problems.begin("ui.device.settings", "设备设置")
        try {
            body(connection.endpoint).also {
                if (endpoint.value === connection) publish(connection.endpoint, connection.endpoint.readState())
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            problems.fail(attempt, error)
            throw error
        }
    }

    fun decode(encoded: String): BindingPairingOfferInfo = decodeRemoteOffer(encoded.trim())

    // The native cancel API addresses a peer. Do not let another invitation replace the
    // attempt between checking its identity and sending the cancellation.
    private val pairingChanges = Mutex()

    suspend fun beginPairing(encoded: String): PairingStatus = pairingChanges.withLock {
        perform { it.beginPairing(encoded.trim()) }
    }

    suspend fun cancelPairing(attempt: PairingStatus): PairingStatus = pairingChanges.withLock {
        perform { endpoint ->
            val current = checkNotNull(attempt.currentIn(endpoint.readState().outgoingPairings)) { L10n.text("配对请求已结束或已更换") }
            when (current.phase) {
                PairingPhase.AWAITING_READY, PairingPhase.AWAITING_APPROVAL -> endpoint.cancelPairing(current.peerId)
                else -> current
            }
        }
    }

    suspend fun forget(peer: String) {
        endpoint.value?.forget(peer)
        perform {
            it.forgetDevice(peer)
            requests.forget(peer)
        }
    }

    suspend fun setEnabled(peer: String, enabled: Boolean) {
        perform { it.setDeviceEnabled(peer, enabled) }
    }

    fun select(peer: String?) = view(setOfNotNull(peer))

    fun view(peers: Set<String>) {
        activity.update { it.copy(peers = peers) }
    }

    fun setForeground(owner: MainActivity, value: Boolean) {
        if (value) visibleActivities.add(owner) else visibleActivities.remove(owner)
        val foreground = visibleActivities.isNotEmpty()
        val previous = activity.getAndUpdate { it.copy(foreground = foreground) }
        if (foreground && !previous.foreground) network?.foreground()
    }

    private suspend fun reportActivity(opened: VeluneRemoteEndpoint) {
        var submitted = emptySet<String>()
        combine(activity, state) { visible, remote ->
            val queued = remote?.outbox.orEmpty().filterNot { it.needsAttention }.map { it.peerId }
            visible.copy(peers = visible.peers + queued)
        }.distinctUntilChanged().collect { target ->
            (submitted - target.peers).forEach { runCatching { opened.setControllerActivity(it, false, false) } }
            target.peers.forEach { runCatching { opened.setControllerActivity(it, true, target.foreground) } }
            submitted = target.peers
        }
    }
}

fun Throwable.describe(): String = L10n.diagnostic(rawDescription())

internal fun Throwable.rawDescription(): String =
    (this as? BindingException.Diagnostic)?.detail ?: message ?: javaClass.simpleName
