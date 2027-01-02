package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.application.AssemblyRule
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.LoadedResource
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.DataTopic
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.map
import app.velune.bindings.application.ResourceBindingReceipt
import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.application.ResourceCatalogSnapshot
import app.velune.bindings.application.ResourceDriftFile
import app.velune.bindings.application.ResourceSaveResult
import app.velune.bindings.application.ResourceTemplate
import app.velune.bindings.application.ResourceTemplateImport
import app.velune.bindings.application.TemplateApplyReport
import app.velune.bindings.application.TemplateApplyTarget
import app.velune.bindings.application.UnmanagedRuntimeResource
import app.velune.bindings.conversation.RuntimeResourceKind
import app.velune.bindings.remote.ControllerPhase
import app.velune.bindings.remote.RemoteServiceSnapshot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

internal interface LibraryRemote {
    suspend fun catalog(peer: String): ResourceCatalogSnapshot
    suspend fun template(peer: String, id: String): ResourceTemplate
    suspend fun save(peer: String, template: ResourceTemplate): ResourceSaveResult
    suspend fun delete(peer: String, id: String)
    suspend fun apply(peer: String, id: String, targets: List<TemplateApplyTarget>): List<TemplateApplyReport>
    suspend fun resolve(peer: String, runtimeId: String, id: String, resolution: ResourceBindingResolution): ResourceBindingReceipt
    suspend fun drift(peer: String, runtimeId: String, id: String): List<ResourceDriftFile>
    suspend fun nativeImport(peer: String, runtimeId: String, id: String): ResourceTemplateImport
    suspend fun preview(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String): ResourceTemplateImport
    suspend fun adopt(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String): ResourceSaveResult
    suspend fun rules(peer: String): List<AssemblyRule>
    suspend fun saveRule(peer: String, rule: AssemblyRule)
    suspend fun deleteRule(peer: String, ruleId: String)
    suspend fun loaded(peer: String): List<LoadedResource>
    suspend fun setOverride(peer: String, templateId: String, enabled: Boolean?)
    suspend fun models(peer: String, runtimeId: String, mode: RuntimeModelReadMode): RuntimeModelCatalog
    fun modelChanges(peer: String): Flow<Unit> = emptyFlow()
}

/** The library belongs to the host, so every call goes through that device's own application handle. */
internal class HubLibraryRemote(private val requests: DeviceRequests) : LibraryRemote {
    private suspend fun <T> read(peer: String, body: (app.velune.bindings.VeluneApplication) -> T) =
        requests.read(peer, NativeOperation.CONFIGURATION_READ, body = body)
    private suspend fun <T> write(peer: String, body: (app.velune.bindings.VeluneApplication) -> T) =
        requests.call(peer, NativeOperation.CONFIGURATION_WRITE, body = body)

    override suspend fun catalog(peer: String) = read(peer) { it.resourceCatalog() }
    override suspend fun template(peer: String, id: String) = read(peer) { it.readResourceTemplate(id) }
    override suspend fun save(peer: String, template: ResourceTemplate) = write(peer) { it.saveResourceTemplate(template) }
    override suspend fun delete(peer: String, id: String) = write(peer) { it.deleteResourceTemplate(id) }
    override suspend fun apply(peer: String, id: String, targets: List<TemplateApplyTarget>) =
        write(peer) { it.applyResourceTemplate(id, targets) }
    override suspend fun resolve(peer: String, runtimeId: String, id: String, resolution: ResourceBindingResolution) =
        write(peer) { it.resolveResourceBinding(runtimeId, id, resolution) }
    override suspend fun drift(peer: String, runtimeId: String, id: String) = read(peer) { it.resourceDrift(runtimeId, id) }
    override suspend fun nativeImport(peer: String, runtimeId: String, id: String) =
        read(peer) { it.resourceNativeImport(runtimeId, id) }
    override suspend fun preview(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String) =
        read(peer) { it.importRuntimeResource(runtimeId, kind, path) }
    override suspend fun adopt(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String) =
        write(peer) { it.adoptRuntimeResource(runtimeId, kind, path) }
    override suspend fun rules(peer: String) = read(peer) { it.assemblyRules() }
    override suspend fun saveRule(peer: String, rule: AssemblyRule) = write(peer) { it.saveAssemblyRule(rule) }
    override suspend fun deleteRule(peer: String, ruleId: String) = write(peer) { it.deleteAssemblyRule(ruleId) }
    override suspend fun loaded(peer: String) = read(peer) { it.loadedResources() }
    override suspend fun setOverride(peer: String, templateId: String, enabled: Boolean?) =
        write(peer) { it.setAssemblyOverride(templateId, enabled) }
    override suspend fun models(peer: String, runtimeId: String, mode: RuntimeModelReadMode) =
        read(peer) { it.runtimeModelObservation(runtimeId, null, null, null, mode) }
    override fun modelChanges(peer: String) = requests.dataChanges(peer, DataTopic.RUNTIME_MODELS).map { Unit }
}

internal data class LibraryConnection(val peer: String, val name: String, val onlineEpoch: ULong?)

internal sealed interface LibrarySelection {
    data class Existing(val id: String) : LibrarySelection
    data class New(val kind: RuntimeResourceKind) : LibrarySelection
}

internal data class LibraryEdit(val draft: TemplateDraft, val saved: TemplateDraft, val invalidJson: String? = null) {
    val dirty get() = invalidJson != null || draft != saved
}

/** A native file the host would replace; the user confirms before it is overwritten. */
internal data class OverwriteRequest(val templateId: String, val conflicts: List<Pair<String, List<String>>>)
internal data class TakeNativeRequest(val templateId: String, val runtimeId: String, val notes: List<String>)
internal data class DriftReview(val templateId: String, val runtimeId: String, val files: List<ResourceDriftFile>? = null, val failure: String? = null)

internal data class ImportCandidate(
    val kind: RuntimeResourceKind,
    val path: String,
    val name: String,
    val notes: List<String>,
    val clashes: Boolean,
) {
    val id get() = "${kind.name}|$path"
    val selectable get() = !clashes
}

internal data class ImportListing(
    val candidates: List<ImportCandidate>? = null,
    val chosen: Set<String> = emptySet(),
    val result: String? = null,
    val failure: String? = null,
    val skipped: List<String> = emptyList(),
    val entries: List<UnmanagedRuntimeResource>? = null,
)

internal data class LibraryDevice(
    val connection: LibraryConnection,
    val catalog: LibraryCatalog? = null,
    val confirmedEpoch: ULong? = null,
    val loading: Boolean = false,
    val refreshing: Boolean = false,
    val failure: String? = null,
    val edits: Map<LibrarySelection, LibraryEdit> = emptyMap(),
    val working: Int = 0,
    val notice: String? = null,
    val overwrite: OverwriteRequest? = null,
    val takeNative: TakeNativeRequest? = null,
    val drift: DriftReview? = null,
    val imports: Map<String, ImportListing> = emptyMap(),
    val assembly: AssemblyView? = null,
) {
    val connected get() = connection.onlineEpoch != null
    val listedNow get() = connected && connection.onlineEpoch == confirmedEpoch
    val busy get() = working > 0
    fun dirty(selection: LibrarySelection) = edits[selection]?.dirty == true
    fun runtimeName(runtimeId: String) = catalog?.runtimeName(runtimeId) ?: runtimeId
    val unsaved get() = edits.filterValues { it.dirty }.keys
}

internal fun libraryGroups(devices: Collection<LibraryDevice>): List<LibraryDevice> =
    devices.sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER) { device: LibraryDevice -> device.connection.name }
        .thenBy { it.connection.peer })

/** [describe] turns a report into the words for what did not land; the wording itself comes from the core. */
internal class LibraryModel(
    internal val scope: CoroutineScope,
    internal val remote: LibraryRemote,
    internal val describe: (TemplateApplyReport) -> String? = { it.incompleteDetail() },
) {
    private val groups = MutableStateFlow<Map<String, LibraryDevice>>(emptyMap())
    val devices = groups.asStateFlow()
    private val gates = mutableMapOf<String, Mutex>()

    constructor(hub: DeviceHub, scope: CoroutineScope) : this(scope, HubLibraryRemote(hub.requests)) {
        updateConnections(libraryConnections(hub.state.value, hub.offline.value))
        scope.launch { combine(hub.state, hub.offline, ::libraryConnections).collect(::updateConnections) }
    }

    fun device(peer: String): LibraryDevice? = groups.value[peer]

    /** A changed connection invalidates anything that waited for the old one; the user's edits stay. */
    fun updateConnections(connections: List<LibraryConnection>) {
        val old = groups.value
        groups.value = connections.associate { connection ->
            val previous = old[connection.peer]
            connection.peer to if (previous == null) LibraryDevice(connection) else {
                val same = previous.connection.onlineEpoch == connection.onlineEpoch
                previous.copy(
                    connection = connection,
                    confirmedEpoch = previous.confirmedEpoch?.takeIf { it == connection.onlineEpoch },
                    failure = previous.failure?.takeIf { same },
                    overwrite = previous.overwrite.takeIf { same },
                    takeNative = previous.takeNative.takeIf { same },
                    drift = previous.drift.takeIf { same },
                    imports = if (same) previous.imports else emptyMap(),
                )
            }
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

    /** Reads one consistent catalog. A failed or outdated read keeps what is already shown. */
    suspend fun refresh(peer: String) = gate(peer).withLock {
        val epoch = groups.value[peer]?.connection?.onlineEpoch ?: return@withLock
        update(peer) { it.copy(loading = true) }
        try {
            val snapshot = remote.catalog(peer)
            update(peer) {
                if (it.connection.onlineEpoch != epoch) it
                else it.copy(catalog = LibraryCatalog(snapshot), confirmedEpoch = epoch, failure = null)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            update(peer) {
                if (it.connection.onlineEpoch != epoch) it
                else it.copy(failure = L10n.text("无法读取资源库：{value}", error.describe()))
            }
        } finally {
            update(peer) { it.copy(loading = false) }
        }
    }

    internal fun gate(peer: String) = gates.getOrPut(peer) { Mutex() }

    internal fun update(peer: String, transform: (LibraryDevice) -> LibraryDevice) {
        groups.update { all -> all[peer]?.let { all + (peer to transform(it)) } ?: all }
    }

    internal fun setNotice(peer: String, text: String?) = update(peer) { it.copy(notice = text) }

    fun dismissNotice(peer: String) = setNotice(peer, null)

    fun requestRefresh(peer: String, manual: Boolean = false) {
        if (manual) update(peer) { it.copy(refreshing = true) }
        scope.launch {
            try {
                refresh(peer)
            } finally {
                if (manual) update(peer) { it.copy(refreshing = false) }
            }
        }
    }

    fun requestManualRefresh() {
        for (device in groups.value.values.filter { it.connected && !it.refreshing }) {
            requestRefresh(device.connection.peer, manual = true)
        }
    }

    /**
     * Runs one action against the host: one at a time per device, only against a listed connection, and a
     * failure always becomes a visible notice. The catalog is read again afterwards whatever happened.
     */
    internal fun perform(peer: String, label: String, action: suspend (LibraryDevice) -> Unit) {
        val device = groups.value[peer] ?: return
        if (!device.listedNow || device.busy) return
        update(peer) { it.copy(working = it.working + 1, notice = null) }
        scope.launch {
            try {
                gate(peer).withLock {
                    check(groups.value[peer]?.let { it.listedNow && it.confirmedEpoch == device.confirmedEpoch } == true) {
                        L10n.text("设备连接已变化，请刷新资源库")
                    }
                    action(device)
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                val unknown = (failure as? BindingException.Diagnostic)?.failureClass == FailureClass.OUTCOME_UNKNOWN
                setNotice(
                    peer,
                    if (unknown) L10n.text("{value}结果待确认，请刷新资源库核对。", label)
                    else L10n.text("无法{0}：{1}", label, failure.describe()),
                )
            } finally {
                update(peer) { it.copy(working = it.working - 1) }
            }
            refresh(peer)
        }
    }
}

internal fun libraryConnections(snapshot: RemoteServiceSnapshot?, offline: Boolean): List<LibraryConnection> {
    val connected = snapshot?.controllers.orEmpty().filter { it.phase == ControllerPhase.CONNECTED }.associateBy { it.peerId }
    return snapshot?.conversationContacts().orEmpty().map { contact ->
        LibraryConnection(
            contact.peerId, deviceLabel(contact.peerId, contact.name, snapshot?.contacts.orEmpty()).text,
            connected[contact.peerId]?.connectionEpoch?.takeUnless { offline },
        )
    }
}
