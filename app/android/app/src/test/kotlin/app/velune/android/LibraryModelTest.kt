package app.velune.android

import app.velune.bindings.application.ResourceBindingCommit
import app.velune.bindings.application.ResourceBindingReceipt
import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.application.ResourceCatalogSnapshot
import app.velune.bindings.application.ResourceDriftFile
import app.velune.bindings.application.ResourceRuntime
import app.velune.bindings.application.ResourceSaveResult
import app.velune.bindings.application.ResourceSyncState
import app.velune.bindings.application.ResourceSyncKnown
import app.velune.bindings.application.ResourceSyncObservation
import app.velune.bindings.application.ResourceReadFailure
import app.velune.bindings.application.ResourceSourceContents
import app.velune.bindings.application.ResourceSourceKnown
import app.velune.bindings.application.ResourceSourceObservation
import app.velune.bindings.application.UnmanagedRuntimeResource
import app.velune.bindings.application.Failure
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.ResourceTemplate
import app.velune.bindings.application.ResourceTemplateContent
import app.velune.bindings.application.ResourceTemplateImport
import app.velune.bindings.application.ResourceTemplateSummary
import app.velune.bindings.application.TemplateApplyOutcome
import app.velune.bindings.application.TemplateApplyReport
import app.velune.bindings.application.TemplateApplyTarget
import app.velune.bindings.conversation.RuntimeResourceKind
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private class FakeLibraryRemote : LibraryRemote {
    val catalogs = mutableMapOf<String, ResourceCatalogSnapshot>()
    val catalogGate = mutableMapOf<String, CompletableDeferred<ResourceCatalogSnapshot>>()
    var catalogFailure: Exception? = null
    var saveReports: List<TemplateApplyReport> = emptyList()
    var applyReports: (List<TemplateApplyTarget>) -> List<TemplateApplyReport> = { emptyList() }
    var applied = mutableListOf<List<TemplateApplyTarget>>()
    var saved = mutableListOf<Pair<String, ResourceTemplate>>()
    var saveFailure: Exception? = null
    var previewFailure: String? = null

    override suspend fun catalog(peer: String): ResourceCatalogSnapshot {
        catalogFailure?.let { throw it }
        return catalogGate[peer]?.await() ?: catalogs.getValue(peer)
    }
    override suspend fun template(peer: String, id: String) = ResourceTemplate(id, "from-$peer", ResourceTemplateContent.Instructions("body"))
    override suspend fun save(peer: String, template: ResourceTemplate): ResourceSaveResult {
        saveFailure?.let { throw it }
        saved += peer to template
        return ResourceSaveResult(ResourceTemplateSummary("id-1", template.name, RuntimeResourceKind.USER_INSTRUCTIONS), saveReports)
    }
    override suspend fun delete(peer: String, id: String) = Unit
    override suspend fun apply(peer: String, id: String, targets: List<TemplateApplyTarget>): List<TemplateApplyReport> {
        applied += targets
        return applyReports(targets)
    }
    override suspend fun resolve(peer: String, runtimeId: String, id: String, resolution: ResourceBindingResolution) =
        ResourceBindingReceipt(null, report(runtimeId, TemplateApplyOutcome.Unchanged), emptyList())
    override suspend fun drift(peer: String, runtimeId: String, id: String): List<ResourceDriftFile> = emptyList()
    override suspend fun nativeImport(peer: String, runtimeId: String, id: String) =
        ResourceTemplateImport(ResourceTemplate(id, "n", ResourceTemplateContent.Instructions("")), emptyList())
    override suspend fun preview(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String): ResourceTemplateImport {
        check(path != previewFailure) { "fixture candidate failure" }
        return ResourceTemplateImport(ResourceTemplate("", path, ResourceTemplateContent.Instructions("")), emptyList())
    }
    override suspend fun adopt(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String): ResourceSaveResult =
        throw IllegalStateException("not used")
    override suspend fun rules(peer: String) = emptyList<app.velune.bindings.application.AssemblyRule>()
    override suspend fun saveRule(peer: String, rule: app.velune.bindings.application.AssemblyRule) = Unit
    override suspend fun deleteRule(peer: String, ruleId: String) = Unit
    override suspend fun loaded(peer: String) = emptyList<app.velune.bindings.application.LoadedResource>()
    override suspend fun setOverride(peer: String, templateId: String, enabled: Boolean?) = Unit
    override suspend fun models(peer: String, runtimeId: String, mode: app.velune.bindings.application.RuntimeModelReadMode) = app.velune.bindings.application.RuntimeModelCatalog()
}

private fun report(runtime: String, outcome: TemplateApplyOutcome) =
    TemplateApplyReport(runtime, outcome, emptyList(), emptyList(), ResourceBindingCommit.Committed)

private fun snapshot(vararg states: Pair<String, ResourceSyncState>) = ResourceCatalogSnapshot(
    templates = listOf(ResourceTemplateSummary("t1", "共享", RuntimeResourceKind.USER_INSTRUCTIONS)),
    statuses = emptyList(),
    syncObservations = states.map { (runtime, state) -> ResourceSyncObservation("t1", runtime, 1uL, 1uL, ResourceSyncKnown(state, 100), null) },
    unmanaged = emptyList(),
    runtimes = listOf(ResourceRuntime("claude", "Claude Code", "claude"), ResourceRuntime("codex", "Codex", "codex")),
)

class LibraryModelTest {
    private val remote = FakeLibraryRemote()
    private val model = LibraryModel(CoroutineScope(Dispatchers.Unconfined), remote) { report ->
        // The wording is written in Rust, which the JVM test has no native library for.
        (report.outcome as? TemplateApplyOutcome.Failed)?.reason
    }
    private fun connect(vararg devices: Triple<String, String, ULong?>) =
        model.updateConnections(devices.map { LibraryConnection(it.first, it.second, it.third) })

    private suspend fun idle(peer: String) = withTimeout(5_000) {
        model.devices.first { all -> all[peer]?.let { !it.busy && !it.loading } == true }[peer]!!
    }

    @Test
    fun sourceFailureKeepsOldCandidatesAndAnotherSourceUpdatesUntilRecovery() = runBlocking {
        val kind = RuntimeResourceKind.SKILLS
        val failure = ResourceReadFailure(200, Failure("fixture read failure", "unavailable", "application", null, FailureClass.UNAVAILABLE))
        fun source(runtime: String, paths: List<String>, version: ULong, at: Long, error: ResourceReadFailure? = null) =
            ResourceSourceObservation(runtime, kind, 1uL, version,
                ResourceSourceKnown(ResourceSourceContents.Supported(paths.map { UnmanagedRuntimeResource(runtime, kind, it) }), at), error)
        val old = source("codex", listOf("old", "still-selectable"), 1uL, 100)
        remote.catalogs["mac"] = snapshot().copy(sources = listOf(old, source("claude", emptyList(), 1uL, 100)))
        connect(Triple("mac", "Mac", 1uL)); idle("mac")
        remote.catalogs["mac"] = snapshot().copy(sources = listOf(
            old.copy(version = 2uL, failure = failure), source("claude", listOf("new"), 2uL, 200),
            ResourceSourceObservation("codex", RuntimeResourceKind.COMMANDS, 1uL, 2uL, null, failure),
            ResourceSourceObservation("claude", RuntimeResourceKind.OUTPUT_STYLES, 1uL, 2uL,
                ResourceSourceKnown(ResourceSourceContents.Unsupported("unsupported fixture"), 200), null),
        ), syncObservations = listOf(
            ResourceSyncObservation("t1", "codex", 1uL, 2uL, ResourceSyncKnown(ResourceSyncState.Synced, 100), failure),
            ResourceSyncObservation("t1", "claude", 1uL, 2uL, null, failure),
        ))
        model.refresh("mac")
        val partial = model.device("mac")!!.catalog!!
        assertTrue(partial.hasFailures)
        assertEquals(ResourceSyncState.Synced, partial.state("t1", "codex"))
        assertNull(partial.state("t1", "claude"))
        assertEquals(LibraryBadge.ATTENTION, partial.badge("t1"))
        assertEquals(listOf("old", "still-selectable"), partial.entries("codex").map { it.path })
        assertEquals(listOf("new"), partial.entries("claude").map { it.path })
        assertEquals(100L, partial.sources("codex").first().lastGood!!.observedAtMs)
        assertTrue(partial.sources("codex").last().caption()!!.contains("fixture read failure"))
        assertTrue(partial.sources("claude").last().caption()!!.contains("unsupported fixture"))
        remote.previewFailure = "old"
        model.loadImports("mac", "codex")
        val imports = withTimeout(5_000) {
            model.devices.first { it["mac"]?.imports?.get("codex")?.candidates != null }.getValue("mac").imports.getValue("codex")
        }
        assertEquals(listOf("still-selectable"), imports.candidates!!.map { it.path })
        assertEquals(1, imports.skipped.size)
        assertEquals(setOf(checkNotNull(imports.candidates).single().id), imports.chosen)
        remote.catalogs["mac"] = snapshot().copy(sources = listOf(source("codex", emptyList(), 3uL, 300), source("claude", listOf("new"), 3uL, 300)))
        model.refresh("mac")
        val recovered = model.device("mac")!!.catalog!!
        assertFalse(recovered.hasFailures)
        assertTrue(recovered.entries("codex").isEmpty())
        assertNull(recovered.sources("codex").single().caption())
        model.loadImports("mac", "codex")
        val empty = withTimeout(5_000) {
            model.devices.first { it["mac"]?.imports?.get("codex")?.candidates?.isEmpty() == true }
        }.getValue("mac").imports.getValue("codex")
        assertTrue(empty.chosen.isEmpty())
        assertTrue(empty.skipped.isEmpty())
    }

    @Test
    fun twoDevicesKeepTheirOwnCatalogStateAndEdits() = runBlocking {
        remote.catalogs["mac"] = snapshot("claude" to ResourceSyncState.Drifted(listOf("a")))
        remote.catalogs["pc"] = snapshot("claude" to ResourceSyncState.Synced)
        connect(Triple("mac", "Mac", 1uL), Triple("pc", "PC", 1uL))
        idle("mac"); idle("pc")
        model.open("mac", LibrarySelection.New(RuntimeResourceKind.USER_INSTRUCTIONS))
        val mac = model.device("mac")!!
        val pc = model.device("pc")!!
        assertEquals(LibraryBadge.ATTENTION, mac.catalog!!.badge("t1"))
        assertEquals(LibraryBadge.SYNCED, pc.catalog!!.badge("t1"))
        assertEquals(1, mac.edits.size)
        assertTrue(pc.edits.isEmpty())
    }

    @Test
    fun aManualRefreshIsVisibleBeforeTheReadAndAutomaticReadsDoNotUseThatState() = runBlocking {
        val slow = CompletableDeferred<ResourceCatalogSnapshot>()
        remote.catalogGate["mac"] = slow
        connect(Triple("mac", "Mac", 1uL))

        val automatic = model.device("mac")!!
        assertTrue(automatic.loading)
        assertFalse(automatic.refreshing)

        model.requestRefresh("mac", manual = true)
        assertTrue(model.device("mac")!!.refreshing)

        slow.complete(snapshot())
        val done = idle("mac")
        assertFalse(done.loading)
        assertFalse(done.refreshing)
    }

    @Test
    fun aCatalogReadFromAnOldConnectionIsDiscarded() = runBlocking {
        val slow = CompletableDeferred<ResourceCatalogSnapshot>()
        remote.catalogGate["mac"] = slow
        connect(Triple("mac", "Mac", 1uL))
        connect(Triple("mac", "Mac", 2uL))
        remote.catalogGate.remove("mac")
        remote.catalogs["mac"] = snapshot("claude" to ResourceSyncState.Synced)
        slow.complete(snapshot("claude" to ResourceSyncState.Drifted(listOf("old"))))
        val device = idle("mac")
        assertEquals(2uL, device.confirmedEpoch)
        assertEquals(LibraryBadge.SYNCED, device.catalog!!.badge("t1"))
    }

    @Test
    fun aFailedRefreshKeepsThePreviousCatalogAndReportsWhy() = runBlocking {
        remote.catalogs["mac"] = snapshot("claude" to ResourceSyncState.Synced)
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        remote.catalogFailure = IllegalStateException("连接中断")
        model.refresh("mac")
        val device = model.device("mac")!!
        assertEquals(1, device.catalog!!.resources.size)
        assertTrue(device.failure!!.contains("连接中断"))
        remote.catalogFailure = null
        model.refresh("mac")
        assertNull(model.device("mac")!!.failure)
    }

    @Test
    fun savingWithAFailedTargetShowsTheReasonAndStillMovesTheDraftToTheSavedResource() = runBlocking {
        remote.catalogs["mac"] = snapshot("claude" to ResourceSyncState.Synced)
        remote.saveReports = listOf(report("claude", TemplateApplyOutcome.Failed("没有写入权限")), report("codex", TemplateApplyOutcome.Update))
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        val fresh = LibrarySelection.New(RuntimeResourceKind.USER_INSTRUCTIONS)
        model.open("mac", fresh)
        model.edit("mac", fresh) { it.copy(name = "规则", body = "内容") }
        var savedId: String? = null
        model.save("mac", fresh) { savedId = it }
        val device = idle("mac")
        assertEquals("已保存，但以下代理未能同步：Claude Code：没有写入权限", device.notice)
        assertEquals("id-1", savedId)
        assertFalse(fresh in device.edits)
        assertFalse(device.dirty(LibrarySelection.Existing("id-1")))
        assertEquals("规则", remote.saved.single().second.name)
    }

    @Test
    fun savingEverythingSyncedLeavesNoNotice() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        remote.saveReports = listOf(report("claude", TemplateApplyOutcome.Update), report("codex", TemplateApplyOutcome.Unchanged))
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        val fresh = LibrarySelection.New(RuntimeResourceKind.USER_INSTRUCTIONS)
        model.open("mac", fresh)
        model.edit("mac", fresh) { it.copy(name = "规则") }
        model.save("mac", fresh)
        assertNull(idle("mac").notice)
    }

    @Test
    fun aDraftWithoutAValidNameOrWithBrokenJsonIsNeverSent() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        val fresh = LibrarySelection.New(RuntimeResourceKind.MCP_SERVERS)
        model.open("mac", fresh)
        model.save("mac", fresh)
        model.edit("mac", fresh) { it.copy(name = "mcp") }
        model.setInvalidJson("mac", fresh, "{")
        model.save("mac", fresh)
        assertTrue(remote.saved.isEmpty())
        assertTrue(model.device("mac")!!.dirty(fresh))
    }

    @Test
    fun aSaveFailureBecomesANoticeAndKeepsTheUnsavedDraft() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        remote.saveFailure = IllegalStateException("名称重复")
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        val fresh = LibrarySelection.New(RuntimeResourceKind.USER_INSTRUCTIONS)
        model.open("mac", fresh)
        model.edit("mac", fresh) { it.copy(name = "规则") }
        model.save("mac", fresh)
        val device = idle("mac")
        assertTrue(device.notice!!.contains("名称重复"))
        assertTrue(device.dirty(fresh))
    }

    @Test
    fun enablingOverANativeFileAsksBeforeOverwritingAndThenRetriesWithOverwrite() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        remote.applyReports = { targets ->
            targets.map { target ->
                if (target.overwrite) report(target.runtimeId, TemplateApplyOutcome.Update)
                else report(target.runtimeId, TemplateApplyOutcome.Conflict(listOf("CLAUDE.md"), emptyList()))
            }
        }
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        model.enable("mac", "t1", listOf("claude"))
        val asked = idle("mac")
        assertEquals(listOf("claude" to listOf("CLAUDE.md")), asked.overwrite!!.conflicts)
        assertNull(asked.notice)
        assertEquals(listOf(false), remote.applied.single().map { it.overwrite })
        model.confirmOverwrite("mac")
        val done = idle("mac")
        assertNull(done.overwrite)
        assertEquals(listOf(true), remote.applied.last().map { it.overwrite })
    }

    @Test
    fun nothingRunsWhileTheDeviceIsOfflineOrBeforeItsCatalogWasRead() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        connect(Triple("mac", "Mac", null))
        model.enable("mac", "t1", listOf("claude"))
        assertTrue(remote.applied.isEmpty())
        assertNull(model.device("mac")!!.catalog)
        assertFalse(model.device("mac")!!.listedNow)
    }

    @Test
    fun aPendingConfirmationDoesNotSurviveAReconnect() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        remote.applyReports = { it.map { target -> report(target.runtimeId, TemplateApplyOutcome.Conflict(listOf("a"), emptyList())) } }
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        model.enable("mac", "t1", listOf("claude"))
        assertNotNull(idle("mac").overwrite)
        connect(Triple("mac", "Mac", 2uL))
        assertNull(model.device("mac")!!.overwrite)
    }

    @Test
    fun unsavedEditsSurviveAReconnect() = runBlocking {
        remote.catalogs["mac"] = snapshot()
        connect(Triple("mac", "Mac", 1uL))
        idle("mac")
        val fresh = LibrarySelection.New(RuntimeResourceKind.USER_INSTRUCTIONS)
        model.open("mac", fresh)
        model.edit("mac", fresh) { it.copy(name = "草稿") }
        connect(Triple("mac", "Mac", null))
        assertEquals(setOf(fresh), model.device("mac")!!.unsaved)
    }
}
