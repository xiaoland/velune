package app.velune.android

import app.velune.bindings.McpJsonOutcome
import app.velune.bindings.application.McpJsonImport
import app.velune.bindings.application.ResourceTemplate
import app.velune.bindings.application.ResourceTemplateContent
import app.velune.bindings.application.TemplateMcpTransport
import app.velune.bindings.application.TemplateSkillFile
import app.velune.bindings.conversation.CommandHook
import app.velune.bindings.conversation.RuntimeResourceKind
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LibraryDraftTest {
    private class FakeJson(val outcome: McpJsonOutcome) : McpJson {
        var rendered: Pair<TemplateMcpTransport, UInt?>? = null
        override fun render(transport: TemplateMcpTransport, timeoutSeconds: UInt?): String {
            rendered = transport to timeoutSeconds
            return "json"
        }
        override fun parse(text: String) = outcome
    }

    private fun roundTrip(template: ResourceTemplate) = TemplateDraft.of(template).toTemplate()

    @Test
    fun everyKindSurvivesEditingWithoutChange() {
        val templates = listOf(
            ResourceTemplate("1", "规则", ResourceTemplateContent.Instructions("正文")),
            ResourceTemplate("2", "技能", ResourceTemplateContent.Skill(listOf(TemplateSkillFile("SKILL.md", "hi".toByteArray(), true)))),
            ResourceTemplate("3", "mcp", ResourceTemplateContent.Mcp(TemplateMcpTransport.Stdio("npx", listOf("-y", "x"), mapOf("A" to "1"), "/tmp"), 30u)),
            ResourceTemplate("4", "远端", ResourceTemplateContent.Mcp(TemplateMcpTransport.Http("https://x", mapOf("K" to "V")), null)),
            ResourceTemplate("5", "命令", ResourceTemplateContent.Command("说明", "[文件]", "做事")),
            ResourceTemplate("6", "助手", ResourceTemplateContent.Subagent("d", "i", "m", null, listOf("Read", "Bash"), "high", listOf("s1"))),
            ResourceTemplate("8", "review", ResourceTemplateContent.Hook(CommandHook("PreToolUse", "Edit|Write", "review", 8u))),
            ResourceTemplate("7", "网关", ResourceTemplateContent.Subagent("d", "i", null, "gw", emptyList(), null, emptyList())),
        )
        for (template in templates) {
            val back = roundTrip(template)
            assertEquals(template.id, back.id)
            assertEquals(template.name, back.name)
            assertEquals(template.content.toString(), back.content.toString())
        }
    }

    @Test
    fun anUntouchedDraftIsNotDirtyAndAnyFieldEditIs() {
        val draft = TemplateDraft.of(ResourceTemplate("1", "规则", ResourceTemplateContent.Instructions("正文")))
        assertFalse(LibraryEdit(draft, draft).dirty)
        assertTrue(LibraryEdit(draft.copy(body = "改"), draft).dirty)
        assertTrue(LibraryEdit(draft, draft, invalidJson = "{").dirty)
    }

    @Test
    fun binaryFilesKeepTheirBytesAndTextFilesAreEditable() {
        val bytes = byteArrayOf(0xFF.toByte(), 0xFE.toByte(), 0x00)
        val draft = TemplateDraft.of(ResourceTemplate("1", "技能", ResourceTemplateContent.Skill(listOf(
            TemplateSkillFile("a.png", bytes, false), TemplateSkillFile("SKILL.md", "你好".toByteArray(), false),
        ))))
        assertNull(draft.skillFiles[0].text)
        assertEquals("你好", draft.skillFiles[1].text)
        val edited = draft.copy(skillFiles = draft.skillFiles.map { if (it.text != null) it.copy(text = "改") else it })
        val files = (edited.toTemplate().content as ResourceTemplateContent.Skill).files
        assertArrayEquals(bytes, files[0].bytes)
        assertEquals("改", String(files[1].bytes))
        assertEquals(draft, TemplateDraft.of(draft.toTemplate()))
    }

    @Test
    fun aBlankNameOrBadTimeoutBlocksSavingButAnEmptyTimeoutDoesNot() {
        val draft = TemplateDraft.blank(RuntimeResourceKind.MCP_SERVERS)
        assertEquals("请填写名称。", draft.problem())
        val named = draft.copy(name = "x")
        assertNull(named.problem())
        assertNotNull(named.copy(timeout = "abc").problem())
        assertNotNull(named.copy(timeout = "-1").problem())
        assertNull(named.copy(timeout = " 30 ").problem())
        assertEquals(30u, named.copy(timeout = " 30 ").timeoutSeconds)
    }

    @Test
    fun mcpJsonIsRenderedAndParsedOnlyByTheSharedCodec() {
        val draft = TemplateDraft.blank(RuntimeResourceKind.MCP_SERVERS).copy(
            command = "node", arguments = "a\n\nb", pairs = listOf(DraftPair("", "x"), DraftPair("K", "V")), timeout = "5",
        )
        val codec = FakeJson(McpJsonOutcome.Rejected("缺少 command"))
        assertEquals("json", draft.mcpJson(codec))
        val (transport, timeout) = codec.rendered!!
        assertEquals(TemplateMcpTransport.Stdio("node", listOf("a", "b"), mapOf("K" to "V"), null), transport)
        assertEquals(5u, timeout)
        assertEquals(McpJsonApplication.Rejected("缺少 command"), draft.applyMcpJson("{", codec))
    }

    @Test
    fun parsedMcpJsonReplacesTheTransportButKeepsAnExistingName() {
        val parsed = McpJsonOutcome.Parsed(McpJsonImport("from-json", TemplateMcpTransport.Http("https://h", mapOf("B" to "2", "A" to "1")), 9u, listOf("extra")))
        val named = TemplateDraft.blank(RuntimeResourceKind.MCP_SERVERS).copy(name = "mine", command = "old")
        val applied = named.applyMcpJson("{}", FakeJson(parsed)) as McpJsonApplication.Applied
        assertEquals("mine", applied.draft.name)
        assertTrue(applied.draft.isHttp)
        assertEquals("https://h", applied.draft.url)
        assertEquals(listOf(DraftPair("A", "1"), DraftPair("B", "2")), applied.draft.pairs)
        assertEquals("9", applied.draft.timeout)
        assertEquals(listOf("extra"), applied.ignored)
        val blank = TemplateDraft.blank(RuntimeResourceKind.MCP_SERVERS).applyMcpJson("{}", FakeJson(parsed)) as McpJsonApplication.Applied
        assertEquals("from-json", blank.draft.name)
    }

    @Test
    fun subagentModelFollowsTheChosenSourceOnly() {
        val draft = TemplateDraft.blank(RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS).copy(
            name = "助手", model = "opus", veluneModel = "gw", modelSource = ModelSource.NATIVE, tools = "Read, Bash\nEdit",
        )
        val native = draft.toTemplate().content as ResourceTemplateContent.Subagent
        assertEquals("opus", native.model)
        assertNull(native.veluneModel)
        assertEquals(listOf("Read", "Bash", "Edit"), native.tools)
        val inherit = draft.copy(modelSource = ModelSource.INHERIT).toTemplate().content as ResourceTemplateContent.Subagent
        assertNull(inherit.model)
        assertNull(inherit.veluneModel)
    }
}
