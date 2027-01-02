package app.velune.android

import app.velune.bindings.application.ResourceCatalogSnapshot
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.ResourceReadFailure
import app.velune.bindings.application.ResourceSourceContents
import app.velune.bindings.application.ResourceSourceObservation
import app.velune.bindings.application.ResourceSyncObservation
import app.velune.bindings.application.ResourceRuntime
import app.velune.bindings.application.ResourceSyncState
import app.velune.bindings.application.ResourceTemplateSummary
import app.velune.bindings.application.TemplateApplyReport
import app.velune.bindings.templateReportIncomplete
import app.velune.bindings.conversation.RuntimeResourceKind

internal val libraryKinds = listOf(
    RuntimeResourceKind.USER_INSTRUCTIONS, RuntimeResourceKind.SKILLS, RuntimeResourceKind.MCP_SERVERS,
    RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS, RuntimeResourceKind.COMMANDS, RuntimeResourceKind.HOOKS,
    RuntimeResourceKind.PATH_RULES, RuntimeResourceKind.OUTPUT_STYLES, RuntimeResourceKind.COMMAND_POLICIES,
)

internal fun resourceCount(count: Int) = if (count == 1) L10n.text("1 项资源") else L10n.text("{value} 项资源", count)

internal fun RuntimeResourceKind.title(): String = when (this) {
    RuntimeResourceKind.USER_INSTRUCTIONS -> L10n.text("指令")
    RuntimeResourceKind.MCP_SERVERS -> L10n.text("MCP 服务器")
    RuntimeResourceKind.SKILLS -> L10n.text("技能")
    RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS -> L10n.text("子代理")
    RuntimeResourceKind.COMMANDS -> L10n.text("命令")
    RuntimeResourceKind.HOOKS -> L10n.text("Hook")
    RuntimeResourceKind.PATH_RULES -> L10n.text("路径规则")
    RuntimeResourceKind.OUTPUT_STYLES -> L10n.text("输出风格")
    RuntimeResourceKind.COMMAND_POLICIES -> L10n.text("命令审批")
}

internal fun RuntimeResourceKind.editorTitle(creating: Boolean): String = when (this) {
    RuntimeResourceKind.USER_INSTRUCTIONS -> if (creating) L10n.text("新建指令") else L10n.text("编辑指令")
    RuntimeResourceKind.MCP_SERVERS -> if (creating) L10n.text("新建 MCP 服务器") else L10n.text("编辑 MCP 服务器")
    RuntimeResourceKind.SKILLS -> if (creating) L10n.text("新建技能") else L10n.text("编辑技能")
    RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS -> if (creating) L10n.text("新建子代理") else L10n.text("编辑子代理")
    RuntimeResourceKind.COMMANDS -> if (creating) L10n.text("新建命令") else L10n.text("编辑命令")
    RuntimeResourceKind.HOOKS -> if (creating) L10n.text("新建 Hook") else L10n.text("编辑 Hook")
    RuntimeResourceKind.PATH_RULES -> if (creating) L10n.text("新建路径规则") else L10n.text("编辑路径规则")
    RuntimeResourceKind.OUTPUT_STYLES -> if (creating) L10n.text("新建输出风格") else L10n.text("编辑输出风格")
    RuntimeResourceKind.COMMAND_POLICIES -> if (creating) L10n.text("新建命令审批") else L10n.text("编辑命令审批")
}

internal val ResourceSyncState?.enabled: Boolean
    get() = when (this) {
        null, is ResourceSyncState.NotEnabled, is ResourceSyncState.Unsupported -> false
        else -> true
    }

/** Drifted and Missing are the only states the user has to decide about; Pending only waits for a sync. */
internal val ResourceSyncState?.needsAttention: Boolean
    get() = this is ResourceSyncState.Drifted || this is ResourceSyncState.Missing

internal fun ResourceSyncState?.title(): String = when (this) {
    null -> L10n.text("尚未读取同步状态")
    is ResourceSyncState.NotEnabled -> L10n.text("未启用")
    is ResourceSyncState.Unsupported -> L10n.diagnostic(reason)
    is ResourceSyncState.Synced -> L10n.text("已同步")
    is ResourceSyncState.Pending -> L10n.text("待同步")
    is ResourceSyncState.Drifted -> L10n.text("原生内容已被修改")
    is ResourceSyncState.Missing -> L10n.text("原生内容已被删除")
}

internal enum class LibraryBadge { NOT_ENABLED, SYNCED, PENDING, ATTENTION }

internal fun LibraryBadge.title(): String? = when (this) {
    LibraryBadge.NOT_ENABLED -> null
    LibraryBadge.SYNCED -> L10n.text("已同步")
    LibraryBadge.PENDING -> L10n.text("待同步")
    LibraryBadge.ATTENTION -> L10n.text("需处理")
}

/** All display values come from the host’s per-source observations. */
internal class LibraryCatalog(snapshot: ResourceCatalogSnapshot) {
    val resources: List<ResourceTemplateSummary> = snapshot.templates
        .sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER, ResourceTemplateSummary::name).thenBy(ResourceTemplateSummary::id))
    val runtimes: List<ResourceRuntime> = snapshot.runtimes
        .sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER, ResourceRuntime::name).thenBy(ResourceRuntime::runtimeId))
    val sources = snapshot.sources
    private val states = snapshot.syncObservations.groupBy { it.templateId }
        .mapValues { (_, list) -> list.associateBy { it.runtimeId } }

    fun resources(kind: RuntimeResourceKind) = resources.filter { it.kind == kind }
    fun summary(id: String) = resources.firstOrNull { it.id == id }
    fun summary(name: String, kind: RuntimeResourceKind) = resources.firstOrNull { it.kind == kind && it.name == name }
    fun observation(templateId: String, runtimeId: String): ResourceSyncObservation? = states[templateId]?.get(runtimeId)
    fun state(templateId: String, runtimeId: String): ResourceSyncState? = observation(templateId, runtimeId)?.lastGood?.state
    fun runtimeName(runtimeId: String) = runtimes.firstOrNull { it.runtimeId == runtimeId }?.name ?: runtimeId
    fun sources(runtimeId: String) = sources.filter { it.runtimeId == runtimeId }
    fun entries(runtimeId: String) = sources(runtimeId).flatMap { it.items }
    val hasFailures get() = sources.any { it.failure != null } || states.values.any { rows -> rows.values.any { it.failure != null } }

    fun badge(templateId: String): LibraryBadge {
        val all = states[templateId]?.values.orEmpty()
        return when {
            all.any { it.failure != null || it.lastGood?.state.needsAttention } -> LibraryBadge.ATTENTION
            all.any { it.lastGood?.state is ResourceSyncState.Pending } -> LibraryBadge.PENDING
            all.any { it.lastGood?.state.enabled } -> LibraryBadge.SYNCED
            else -> LibraryBadge.NOT_ENABLED
        }
    }

    fun attentionCount(kind: RuntimeResourceKind) = resources(kind).count { badge(it.id) == LibraryBadge.ATTENTION }
    fun enabledCount(templateId: String) = states[templateId]?.values.orEmpty().count { it.lastGood?.state.enabled }
}

/** Null when the target is fully handled. The wording is written once in Rust; this only translates and joins it. */
internal fun TemplateApplyReport.incompleteDetail(): String? = renderIncomplete(templateReportIncomplete(this))

/** Parts without arguments may be core diagnostics, which have their own translation patterns. */
internal fun renderIncomplete(parts: List<LocalizedText>): String? =
    parts.takeIf { it.isNotEmpty() }?.joinToString(L10n.text("；")) { part ->
        if (part.args.isEmpty()) L10n.diagnostic(part.template) else L10n.text(part)
    }

internal fun List<TemplateApplyReport>.incompleteDetailsWith(
    runtimeName: (String) -> String,
    detail: (TemplateApplyReport) -> String?,
): List<String> =
    mapNotNull { report -> detail(report)?.let { L10n.text("{0}：{1}", runtimeName(report.runtimeId), it) } }

/** The known result is independent of the most recent failure. */
internal val ResourceSourceObservation.items
    get() = (lastGood?.contents as? ResourceSourceContents.Supported)?.items.orEmpty()

internal fun ResourceReadFailure.message(lastSuccess: Long?): String {
    val reason = L10n.text("读取失败：{value}", L10n.diagnostic(cause.message))
    return if (lastSuccess == null) reason else L10n.text("{0}，{1}", reason, L10n.text("上次成功（{value}）",
        java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM, java.text.DateFormat.SHORT).format(java.util.Date(lastSuccess))))
}

/** Failure or lack of support. Having nothing to import is said once per agent, not per kind. */
internal fun ResourceSourceObservation.caption(): String? = failure?.message(lastGood?.observedAtMs)
    ?: (lastGood?.contents as? ResourceSourceContents.Unsupported)?.let { L10n.text("不支持：{value}", L10n.diagnostic(it.reason)) }
