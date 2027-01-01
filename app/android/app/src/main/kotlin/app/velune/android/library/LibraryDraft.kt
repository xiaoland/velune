package app.velune.android

import app.velune.bindings.McpJsonOutcome
import app.velune.bindings.application.ResourceTemplate
import app.velune.bindings.application.ResourceTemplateContent
import app.velune.bindings.application.TemplateMcpTransport
import app.velune.bindings.application.TemplateSkillFile
import app.velune.bindings.conversation.CommandHook
import app.velune.bindings.conversation.RuntimeResourceKind
import app.velune.bindings.resourceMcpFromJson
import app.velune.bindings.resourceMcpJson
import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.CodingErrorAction

/** MCP JSON rules live in Rust; the client never parses the text itself. */
internal interface McpJson {
    fun render(transport: TemplateMcpTransport, timeoutSeconds: UInt?): String
    fun parse(text: String): McpJsonOutcome
}

internal object RustMcpJson : McpJson {
    override fun render(transport: TemplateMcpTransport, timeoutSeconds: UInt?) = resourceMcpJson(transport, timeoutSeconds)
    override fun parse(text: String) = resourceMcpFromJson(text)
}

internal enum class ModelSource { INHERIT, NATIVE, VELUNE }

internal data class DraftPair(val key: String, val value: String)

/** Text files are edited as text; anything that is not valid UTF-8 keeps its bytes and is shown read-only. */
internal data class DraftSkillFile(
    val path: String,
    val text: String?,
    val bytes: ByteArray,
    val executable: Boolean,
) {
    val encoded: ByteArray get() = text?.toByteArray(Charsets.UTF_8) ?: bytes
    override fun equals(other: Any?) = other is DraftSkillFile && path == other.path && text == other.text &&
        executable == other.executable && bytes.contentEquals(other.bytes)
    override fun hashCode() = listOf(path, text, executable, bytes.contentHashCode()).hashCode()

    companion object {
        fun text(path: String, text: String, executable: Boolean = false) = DraftSkillFile(path, text, ByteArray(0), executable)
        fun of(file: TemplateSkillFile) = DraftSkillFile(file.path, decode(file.bytes), file.bytes, file.executable)
        private fun decode(bytes: ByteArray): String? = try {
            Charsets.UTF_8.newDecoder().onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT).decode(ByteBuffer.wrap(bytes)).toString()
        } catch (_: CharacterCodingException) { null }
    }
}

internal sealed interface McpJsonApplication {
    data class Applied(val draft: TemplateDraft, val ignored: List<String>) : McpJsonApplication
    data class Rejected(val reason: String) : McpJsonApplication
}

internal data class TemplateDraft(
    val kind: RuntimeResourceKind,
    val id: String = "",
    val name: String = "",
    val body: String = "",
    val description: String = "",
    val argumentHint: String = "",
    val modelSource: ModelSource = ModelSource.INHERIT,
    val model: String = "",
    val veluneModel: String = "",
    val tools: String = "",
    val effort: String = "",
    val skills: List<String> = emptyList(),
    val skillFiles: List<DraftSkillFile> = emptyList(),
    val isHttp: Boolean = false,
    val command: String = "",
    val arguments: String = "",
    val url: String = "",
    val cwd: String = "",
    val pattern: String = "",
    val hookEvent: String = "PreToolUse",
    val hookMatcher: String = "",
    val timeout: String = "",
    val pairs: List<DraftPair> = emptyList(),
) {
    val timeoutSeconds: UInt? get() = timeout.trim().toUIntOrNull()

    /** The reason this draft cannot be saved, or null. */
    fun problem(): String? = when {
        name.isBlank() -> L10n.text("请填写名称。")
        kind == RuntimeResourceKind.HOOKS && body.isBlank() -> L10n.text("请填写有效的 Hook 命令")
        kind == RuntimeResourceKind.HOOKS && timeoutSeconds == 0u -> L10n.text("Hook 超时必须大于零")
        timeout.isNotBlank() && timeoutSeconds == null -> L10n.text("超时必须是非负整数。")
        else -> null
    }

    private fun mcpTransport(): TemplateMcpTransport {
        val map = pairs.filter { it.key.isNotEmpty() }.associate { it.key to it.value }
        return if (isHttp) TemplateMcpTransport.Http(url, map) else TemplateMcpTransport.Stdio(
            command, arguments.split('\n').map { it.trimEnd('\r') }.filter { it.isNotEmpty() }, map,
            cwd.trim().ifEmpty { null },
        )
    }

    fun mcpJson(codec: McpJson = RustMcpJson): String = codec.render(mcpTransport(), timeoutSeconds)

    fun applyMcpJson(text: String, codec: McpJson = RustMcpJson): McpJsonApplication =
        when (val outcome = codec.parse(text)) {
            is McpJsonOutcome.Rejected -> McpJsonApplication.Rejected(outcome.reason)
            is McpJsonOutcome.Parsed -> {
                val imported = outcome.imported
                val named = if (name.isBlank()) copy(name = imported.name.orEmpty()) else this
                val base = named.copy(timeout = imported.timeoutSeconds?.toString().orEmpty())
                McpJsonApplication.Applied(
                    when (val transport = imported.transport) {
                        is TemplateMcpTransport.Http -> base.copy(
                            isHttp = true, url = transport.url,
                            pairs = transport.headers.toSortedMap().map { DraftPair(it.key, it.value) },
                        )
                        is TemplateMcpTransport.Stdio -> base.copy(
                            isHttp = false, command = transport.command, arguments = transport.args.joinToString("\n"),
                            cwd = transport.cwd.orEmpty(),
                            pairs = transport.env.toSortedMap().map { DraftPair(it.key, it.value) },
                        )
                    },
                    imported.ignored,
                )
            }
        }

    fun toTemplate(): ResourceTemplate {
        val content = when (kind) {
            RuntimeResourceKind.USER_INSTRUCTIONS -> ResourceTemplateContent.Instructions(body)
            RuntimeResourceKind.SKILLS -> ResourceTemplateContent.Skill(skillFiles.map { TemplateSkillFile(it.path, it.encoded, it.executable) })
            RuntimeResourceKind.MCP_SERVERS -> ResourceTemplateContent.Mcp(mcpTransport(), timeoutSeconds)
            RuntimeResourceKind.PATH_RULES -> ResourceTemplateContent.PathRule(pattern, body)
            RuntimeResourceKind.OUTPUT_STYLES -> ResourceTemplateContent.OutputStyle(body)
            RuntimeResourceKind.COMMAND_POLICIES -> ResourceTemplateContent.CommandPolicy(body)
            RuntimeResourceKind.HOOKS -> ResourceTemplateContent.Hook(
                CommandHook(hookEvent, hookMatcher.ifEmpty { null }, body, timeoutSeconds),
            )
            RuntimeResourceKind.COMMANDS -> ResourceTemplateContent.Command(description, argumentHint.trim().ifEmpty { null }, body)
            RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS -> ResourceTemplateContent.Subagent(
                description = description, instructions = body,
                model = model.trim().takeIf { modelSource == ModelSource.NATIVE && it.isNotEmpty() },
                veluneModel = veluneModel.trim().takeIf { modelSource == ModelSource.VELUNE && it.isNotEmpty() },
                tools = tools.split(',', '\n').map(String::trim).filter(String::isNotEmpty),
                effort = effort.ifEmpty { null }, skills = skills,
            )
        }
        return ResourceTemplate(id, name.trim(), content)
    }

    companion object {
        fun blank(kind: RuntimeResourceKind) = TemplateDraft(
            kind,
            skillFiles = if (kind == RuntimeResourceKind.SKILLS) listOf(DraftSkillFile.text("SKILL.md", "---\nname: \ndescription: \n---\n\n")) else emptyList(),
        )

        fun of(template: ResourceTemplate): TemplateDraft = when (val content = template.content) {
            is ResourceTemplateContent.Instructions -> TemplateDraft(RuntimeResourceKind.USER_INSTRUCTIONS, template.id, template.name, body = content.body)
            is ResourceTemplateContent.Skill -> TemplateDraft(
                RuntimeResourceKind.SKILLS, template.id, template.name, skillFiles = content.files.map(DraftSkillFile::of),
            )
            is ResourceTemplateContent.Mcp -> {
                val base = TemplateDraft(RuntimeResourceKind.MCP_SERVERS, template.id, template.name, timeout = content.timeoutSeconds?.toString().orEmpty())
                when (val transport = content.transport) {
                    is TemplateMcpTransport.Stdio -> base.copy(
                        command = transport.command, arguments = transport.args.joinToString("\n"), cwd = transport.cwd.orEmpty(),
                        pairs = transport.env.toSortedMap().map { DraftPair(it.key, it.value) },
                    )
                    is TemplateMcpTransport.Http -> base.copy(
                        isHttp = true, url = transport.url, pairs = transport.headers.toSortedMap().map { DraftPair(it.key, it.value) },
                    )
                }
            }
            is ResourceTemplateContent.PathRule -> TemplateDraft(
                RuntimeResourceKind.PATH_RULES, template.id, template.name, pattern = content.pattern, body = content.body,
            )
            is ResourceTemplateContent.OutputStyle -> TemplateDraft(
                RuntimeResourceKind.OUTPUT_STYLES, template.id, template.name, body = content.body,
            )
            is ResourceTemplateContent.CommandPolicy -> TemplateDraft(
                RuntimeResourceKind.COMMAND_POLICIES, template.id, template.name, body = content.body,
            )
            is ResourceTemplateContent.Hook -> TemplateDraft(
                RuntimeResourceKind.HOOKS, template.id, template.name,
                hookEvent = content.config.event, hookMatcher = content.config.matcher.orEmpty(),
                body = content.config.command, timeout = content.config.timeoutSeconds?.toString().orEmpty(),
            )
            is ResourceTemplateContent.Command -> TemplateDraft(
                RuntimeResourceKind.COMMANDS, template.id, template.name,
                body = content.body, description = content.description, argumentHint = content.argumentHint.orEmpty(),
            )
            is ResourceTemplateContent.Subagent -> TemplateDraft(
                RuntimeResourceKind.NATIVE_AGENT_DEFINITIONS, template.id, template.name,
                body = content.instructions, description = content.description, tools = content.tools.joinToString(", "),
                model = content.model.orEmpty(), veluneModel = content.veluneModel.orEmpty(),
                modelSource = when {
                    content.veluneModel != null -> ModelSource.VELUNE
                    content.model != null -> ModelSource.NATIVE
                    else -> ModelSource.INHERIT
                },
                effort = content.effort.orEmpty(), skills = content.skills,
            )
        }
    }
}
