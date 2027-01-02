package app.velune.android

import app.velune.bindings.application.AssemblyCondition
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.ResourceCatalogSnapshot
import app.velune.bindings.application.ResourceFileEffect
import app.velune.bindings.application.ResourceFileResult
import app.velune.bindings.application.ResourceBindingCommit
import app.velune.bindings.application.ResourceRuntime
import app.velune.bindings.application.ResourceSyncState
import app.velune.bindings.application.ResourceSyncKnown
import app.velune.bindings.application.ResourceSyncObservation
import app.velune.bindings.application.ResourceTemplateSummary
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.TemplateApplyOutcome
import app.velune.bindings.application.TemplateApplyReport
import app.velune.bindings.conversation.ModelSelection
import app.velune.bindings.conversation.RuntimeResourceKind
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LibraryCatalogTest {
    @Test
    fun reselectingAgentKeepsRuleModelButAnotherAgentDropsIt() {
        val rule = AssemblyCondition("project", "codex", "provider", "fast", "host")
        assertEquals(rule, rule.selectKind("codex"))
        assertEquals(rule.copy(agentKind = "pi", model = null), rule.selectKind("pi"))
        assertEquals(rule.copy(agentKind = null, model = null), rule.selectKind(null))
    }

    @Test
    fun rulePickerDistinguishesSameNameAndDeduplicatesByAgentModelId() {
        val native = RuntimeModel(ModelSelection.Native(null, "fast-v2"), "Review", emptyList())
        val managed = RuntimeModel(ModelSelection.Managed("record"), "Review", emptyList(), "deep-v3")
        val choices = ruleModelOptions(listOf(native, managed, managed.copy(name = "Another alias")))
        assertEquals(listOf("fast-v2", "deep-v3"), choices.filter { it.matches("review") }.map { it.id })
        assertEquals("deep-v3", choices.single { it.matches("DEEP-V") }.id)
        assertFalse(choices.any { it.matches("record") })
    }

    private fun summary(id: String, name: String, kind: RuntimeResourceKind = RuntimeResourceKind.SKILLS) =
        ResourceTemplateSummary(id, name, kind)
    private fun status(id: String, runtime: String, state: ResourceSyncState) = ResourceSyncObservation(id, runtime, 1uL, 1uL, ResourceSyncKnown(state, 100), null)
    private fun catalog(templates: List<ResourceTemplateSummary>, statuses: List<ResourceSyncObservation>) = LibraryCatalog(
        ResourceCatalogSnapshot(
            templates = templates, statuses = emptyList(), unmanaged = emptyList(), syncObservations = statuses,
            runtimes = listOf(ResourceRuntime("claude", "Claude Code", "claude"), ResourceRuntime("codex", "Codex", "codex")),
        ),
    )
    private fun report(runtime: String, outcome: TemplateApplyOutcome, files: List<ResourceFileResult> = emptyList()) =
        TemplateApplyReport(runtime, outcome, emptyList(), files, ResourceBindingCommit.Committed)

    @Test
    fun driftedOrMissingNeedsAttentionButSyncedAndPendingDoNot() {
        val library = catalog(
            listOf(summary("drift", "A"), summary("missing", "B"), summary("ok", "C"), summary("wait", "D"), summary("off", "E")),
            listOf(
                status("drift", "claude", ResourceSyncState.Drifted(listOf("a.md"))),
                status("drift", "codex", ResourceSyncState.Synced),
                status("missing", "claude", ResourceSyncState.Missing(listOf("b.md"))),
                status("ok", "claude", ResourceSyncState.Synced),
                status("ok", "codex", ResourceSyncState.Synced),
                status("wait", "claude", ResourceSyncState.Pending),
                status("off", "claude", ResourceSyncState.NotEnabled),
                status("off", "codex", ResourceSyncState.Unsupported("不支持")),
            ),
        )
        assertEquals(LibraryBadge.ATTENTION, library.badge("drift"))
        assertEquals(LibraryBadge.ATTENTION, library.badge("missing"))
        assertEquals(LibraryBadge.SYNCED, library.badge("ok"))
        assertEquals(LibraryBadge.PENDING, library.badge("wait"))
        assertEquals(LibraryBadge.NOT_ENABLED, library.badge("off"))
        assertEquals(2, library.attentionCount(RuntimeResourceKind.SKILLS))
        assertEquals(0, library.attentionCount(RuntimeResourceKind.COMMANDS))
        assertTrue(ResourceSyncState.Missing(emptyList()).needsAttention)
        assertFalse(ResourceSyncState.Pending.needsAttention)
        assertFalse(ResourceSyncState.Unsupported("x").enabled)
    }

    @Test
    fun aStatusOfAnotherResourceNeverChangesThisBadge() {
        val library = catalog(
            listOf(summary("a", "A"), summary("b", "B")),
            listOf(status("b", "claude", ResourceSyncState.Drifted(listOf("x")))),
        )
        assertEquals(LibraryBadge.NOT_ENABLED, library.badge("a"))
        assertNull(library.state("a", "claude"))
        assertEquals("Codex", library.runtimeName("codex"))
        assertEquals("unknown", library.runtimeName("unknown"))
    }

    @Test
    fun resourcesSortByNameThenIdAndFilterByKind() {
        val library = catalog(
            listOf(summary("2", "beta"), summary("1", "Alpha"), summary("3", "alpha"), summary("4", "命令", RuntimeResourceKind.COMMANDS)),
            emptyList(),
        )
        assertEquals(listOf("1", "3", "2"), library.resources(RuntimeResourceKind.SKILLS).map { it.id })
        assertEquals(listOf("4"), library.resources(RuntimeResourceKind.COMMANDS).map { it.id })
    }

    @Test
    fun incompleteDetailsNameTheRuntimeAndJoinTheCoreWrittenParts() {
        val names = { id: String -> if (id == "claude") "Claude Code" else id }
        val parts = mapOf(
            "claude" to listOf(LocalizedText("磁盘已满", emptyList()), LocalizedText("{0}（已写入）", listOf("a/SKILL.md"))),
            "codex" to listOf(LocalizedText("不支持技能", emptyList())),
            "done" to emptyList(),
        )
        val reports = parts.keys.map { report(it, TemplateApplyOutcome.Unchanged) }
        assertEquals(
            listOf("Claude Code：磁盘已满；a/SKILL.md（已写入）", "codex：不支持技能"),
            reports.incompleteDetailsWith(names) { renderIncomplete(parts.getValue(it.runtimeId)) },
        )
        assertNull(renderIncomplete(emptyList()))
    }

    @Test
    fun lineDiffMarksOnlyTheChangedLines() {
        val diff = lineDiff("a\nb\nc", "a\nB\nc")
        assertEquals(
            listOf(DiffLine(DiffMark.SAME, "a"), DiffLine(DiffMark.REMOVED, "b"), DiffLine(DiffMark.ADDED, "B"), DiffLine(DiffMark.SAME, "c")),
            diff,
        )
        assertEquals(listOf(DiffLine(DiffMark.ADDED, "x")), lineDiff(null, "x"))
        assertEquals(listOf(DiffLine(DiffMark.REMOVED, "x")), lineDiff("x", null))
        assertTrue(lineDiff("same", "same").all { it.mark == DiffMark.SAME })
    }
}
