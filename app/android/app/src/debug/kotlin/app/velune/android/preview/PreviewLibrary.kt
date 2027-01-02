package app.velune.android.preview

import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import app.velune.android.LibraryConnection
import app.velune.android.LibraryContent
import app.velune.android.LibraryModel
import app.velune.android.LibraryRemote
import app.velune.android.TemplateDraft
import app.velune.bindings.application.AssemblyCondition
import app.velune.bindings.application.AssemblyEffect
import app.velune.bindings.application.AssemblyRule
import app.velune.bindings.application.LoadedResource
import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.application.ResourceCatalogSnapshot
import app.velune.bindings.application.ResourceDriftFile
import app.velune.bindings.application.ResourceRuntime
import app.velune.bindings.application.ResourceSyncState
import app.velune.bindings.application.ResourceSyncKnown
import app.velune.bindings.application.ResourceSyncObservation
import app.velune.bindings.application.ResourceSourceContents
import app.velune.bindings.application.ResourceSourceKnown
import app.velune.bindings.application.ResourceSourceObservation
import app.velune.bindings.application.ResourceTemplate
import app.velune.bindings.application.ResourceTemplateImport
import app.velune.bindings.application.ResourceTemplateSummary
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.RuntimeModelKnown
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.TemplateApplyTarget
import app.velune.bindings.application.UnmanagedRuntimeResource
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.RuntimeResourceKind

@Composable
internal fun PreviewLibrary(gallery: PreviewGallery, multiple: Boolean = false) {
    val scope = rememberCoroutineScope()
    val model = remember(scope, multiple) {
        LibraryModel(scope, SampleLibrary()).apply {
            updateConnections(buildList {
                add(LibraryConnection("mac", "工作室 Mac mini", 1uL))
                if (multiple) {
                    add(LibraryConnection("win", "Windows", 1uL))
                    add(LibraryConnection("offline", "MacBook Air", null))
                }
            })
        }
    }
    val devices by model.devices.collectAsState()
    LibraryContent(model, devices, model::requestManualRefresh, gallery::back)
}

/** A read-only catalog. Trying to write exercises recovery without touching a real host. */
private class SampleLibrary : LibraryRemote {
    private var failRead = true
    private var failRefresh = false
    private var failImport = true
    private var failModels = true
    private val items = listOf(
        ResourceTemplateSummary("review", "代码评审", RuntimeResourceKind.USER_INSTRUCTIONS),
        ResourceTemplateSummary("long", "移动端发布前检查与多设备兼容性回归清单（含离线恢复）", RuntimeResourceKind.USER_INSTRUCTIONS),
        ResourceTemplateSummary("docs", "文档协作", RuntimeResourceKind.USER_INSTRUCTIONS),
        ResourceTemplateSummary("bug", "复现问题", RuntimeResourceKind.USER_INSTRUCTIONS),
        ResourceTemplateSummary("verify", "verify-release", RuntimeResourceKind.SKILLS),
        ResourceTemplateSummary("git", "Git", RuntimeResourceKind.MCP_SERVERS),
        ResourceTemplateSummary("tests", "tester", RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS),
        ResourceTemplateSummary("brief", "brief", RuntimeResourceKind.COMMANDS),
    )
    override suspend fun catalog(peer: String): ResourceCatalogSnapshot {
        if (peer == "mac" && failRefresh) {
            failRefresh = false
            error("目录读取超时")
        }
        return snapshot(peer)
    }

    private fun snapshot(peer: String) = ResourceCatalogSnapshot(
        templates = if (peer == "mac") items else emptyList(),
        statuses = emptyList(),
        syncObservations = if (peer == "mac") listOf(
            ResourceSyncObservation("review", "codex", 1uL, 1uL, ResourceSyncKnown(ResourceSyncState.Synced, 100), null),
            ResourceSyncObservation("long", "codex", 1uL, 1uL, ResourceSyncKnown(ResourceSyncState.Pending, 100), null),
            ResourceSyncObservation("docs", "claude", 1uL, 1uL, ResourceSyncKnown(ResourceSyncState.Drifted(listOf("CLAUDE.md")), 100), null),
            ResourceSyncObservation("git", "codex", 1uL, 1uL, ResourceSyncKnown(ResourceSyncState.Synced, 100), null),
        ) else emptyList(),
        unmanaged = emptyList(),
        sources = if (peer == "mac") listOf(ResourceSourceObservation("codex", RuntimeResourceKind.SKILLS, 1uL, 1uL,
            ResourceSourceKnown(ResourceSourceContents.Supported(listOf(UnmanagedRuntimeResource("codex", RuntimeResourceKind.SKILLS, "skills/test/SKILL.md"))), 100), null)) else emptyList(),
        runtimes = listOf(ResourceRuntime("codex", "Codex", "codex"), ResourceRuntime("claude", "Claude Code", "claude"),
            ResourceRuntime("pi", "Pi", "pi")),
    )
    override suspend fun template(peer: String, id: String): ResourceTemplate {
        // The first read of 复现问题 and its automatic catalog refresh both fail.
        if (id == "bug" && failRead) {
            failRead = false
            failRefresh = true
            error("连接中断")
        }
        val item = items.single { it.id == id }
        return TemplateDraft.blank(item.kind).copy(
            id = id, name = item.name, description = "检查关键流程并记录复现步骤。", command = "uvx", arguments = "mcp-server-git",
            body = "先确认改动影响的用户路径，再检查失败后的恢复方式。\n\n按影响范围列出问题，附上复现步骤和建议。\n每条建议只解决一个问题。",
        ).toTemplate()
    }

    private fun unavailable(): Nothing = error("预览中的设备不可写")
    override suspend fun save(peer: String, template: ResourceTemplate) = unavailable()
    override suspend fun delete(peer: String, id: String) = unavailable()
    override suspend fun apply(peer: String, id: String, targets: List<TemplateApplyTarget>) = unavailable()
    override suspend fun resolve(peer: String, runtimeId: String, id: String, resolution: ResourceBindingResolution) = unavailable()
    override suspend fun drift(peer: String, runtimeId: String, id: String) = emptyList<ResourceDriftFile>()
    override suspend fun nativeImport(peer: String, runtimeId: String, id: String) = unavailable()
    override suspend fun preview(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String): ResourceTemplateImport {
        if (failImport) {
            failImport = false
            error("读取文件超时")
        }
        return ResourceTemplateImport(TemplateDraft.blank(kind).copy(name = "test").toTemplate(), emptyList())
    }
    override suspend fun adopt(peer: String, runtimeId: String, kind: RuntimeResourceKind, path: String) = unavailable()
    override suspend fun rules(peer: String) = if (peer == "mac") listOf(
        AssemblyRule("default", "默认审查", AssemblyCondition(null, null, null, null, null), AssemblyEffect.ENABLE, listOf("review")),
    ) else emptyList()
    override suspend fun saveRule(peer: String, rule: AssemblyRule) = unavailable()
    override suspend fun deleteRule(peer: String, ruleId: String) = unavailable()
    override suspend fun loaded(peer: String) = emptyList<LoadedResource>()
    override suspend fun setOverride(peer: String, templateId: String, enabled: Boolean?) = unavailable()
    override suspend fun models(peer: String, runtimeId: String, mode: RuntimeModelReadMode): RuntimeModelCatalog {
        if (runtimeId == "pi") return RuntimeModelCatalog(lastGood = RuntimeModelKnown(emptyList(), 0L, true))
        if (runtimeId == "claude" && failModels) {
            failModels = false
            error("读取超时")
        }
        val catalog = (1..42).map { index ->
            RuntimeModel(ModelSelection.Native(null, "release-$index"), if (index < 3) "代码评审" else "项目助手 $index", emptyList())
        }
        return RuntimeModelCatalog(lastGood = RuntimeModelKnown(catalog + catalog.first(), 0L, true))
    }
}
