import Foundation
import VeluneBindings

struct ResourceFailure: Equatable {
    enum Kind { case conflict, other }
    var kind: Kind
    var message: String

    init(_ error: Error) {
        var cause = error
        while let transport = cause as? TransportError, case .operation(_, let inner) = transport { cause = inner }
        if let transport = cause as? TransportError, case .diagnostic(_, let detail, let code, _, _, _) = transport {
            kind = code == "conflict" ? .conflict : .other
            message = L10n.diagnostic(detail)
        } else {
            kind = .other
            message = L10n.diagnostic(cause.localizedDescription)
        }
    }
}

extension RuntimeResourceKind {
    var templateTitle: String {
        switch self {
        case .userInstructions: L10n.text("指令")
        case .mcpServers: L10n.text("MCP 服务器")
        case .skills: L10n.text("技能")
        case .nativeAgentDefinitions: L10n.text("子代理")
        case .commands: L10n.text("命令")
        case .hooks: L10n.text("Hook")
        case .pathRules: L10n.text("路径规则")
        case .outputStyles: L10n.text("输出风格")
        case .commandPolicies: L10n.text("命令审批")
        }
    }
    var creationTitle: String {
        switch self {
        case .userInstructions: L10n.text("新建指令")
        case .mcpServers: L10n.text("新建 MCP 服务器")
        case .skills: L10n.text("新建技能")
        case .nativeAgentDefinitions: L10n.text("新建子代理")
        case .commands: L10n.text("新建命令")
        case .hooks: L10n.text("新建 Hook")
        case .pathRules: L10n.text("新建路径规则")
        case .outputStyles: L10n.text("新建输出风格")
        case .commandPolicies: L10n.text("新建命令审批")
        }
    }
    var templateSymbol: String {
        switch self {
        case .userInstructions: "doc.text"
        case .mcpServers: "server.rack"
        case .skills: "wand.and.stars"
        case .nativeAgentDefinitions: "person.2"
        case .commands: "slash.circle"
        case .hooks: "bolt.horizontal.circle"
        case .pathRules: "doc.badge.gearshape"
        case .outputStyles: "textformat"
        case .commandPolicies: "checkmark.shield"
        }
    }
    static let templateKinds: [RuntimeResourceKind] = [.userInstructions, .skills, .mcpServers, .nativeAgentDefinitions, .commands, .hooks,
                                                        .pathRules, .outputStyles, .commandPolicies]
}

struct DraftSkillFile: Identifiable, Equatable {
    let id = UUID()
    var path: String
    var text: String?
    var bytes: Data
    var executable: Bool
    init(path: String, text: String, executable: Bool = false) { self.path = path; self.text = text; self.bytes = Data(); self.executable = executable }
    init(path: String, bytes: Data, executable: Bool) {
        self.path = path; self.bytes = bytes; self.executable = executable
        text = String(data: bytes, encoding: .utf8)
    }
    var encoded: Data { text.map { Data($0.utf8) } ?? bytes }
}

struct DraftKeyValue: Identifiable, Equatable {
    let id = UUID()
    var key: String
    var value: String
}

struct TemplateDraft: Equatable {
    var id = ""
    var kind: RuntimeResourceKind
    var name = ""
    var body = ""
    var description = ""
    var argumentHint = ""
    enum ModelSource: Hashable { case inherit, native, velune }
    var modelSource = ModelSource.inherit
    var model = ""
    var veluneModel = ""
    var tools = ""
    var effort = ""
    var skills: [String] = []
    var skillFiles: [DraftSkillFile] = []
    var isHTTP = false
    var command = ""
    var arguments = ""
    var url = ""
    var cwd = ""
    var pattern = ""
    var hookEvent = "PreToolUse"
    var hookMatcher = ""
    var timeout = ""
    var pairs: [DraftKeyValue] = []

    init(kind: RuntimeResourceKind) {
        self.kind = kind
        if kind == .skills { skillFiles = [DraftSkillFile(path: "SKILL.md", text: "---\nname: \ndescription: \n---\n\n")] }
    }

    init(_ template: ResourceTemplate) {
        id = template.id; name = template.name
        kind = .userInstructions
        switch template.content {
        case .instructions(let body): kind = .userInstructions; self.body = body
        case .skill(let files):
            kind = .skills
            skillFiles = files.map { DraftSkillFile(path: $0.path, bytes: $0.bytes, executable: $0.executable) }
        case .mcp(let transport, let timeoutSeconds):
            kind = .mcpServers
            timeout = timeoutSeconds.map(String.init) ?? ""
            switch transport {
            case .stdio(let command, let args, let env, let cwd):
                self.command = command; arguments = args.joined(separator: "\n"); self.cwd = cwd ?? ""
                pairs = env.sorted { $0.key < $1.key }.map { DraftKeyValue(key: $0.key, value: $0.value) }
            case .http(let url, let headers):
                isHTTP = true; self.url = url
                pairs = headers.sorted { $0.key < $1.key }.map { DraftKeyValue(key: $0.key, value: $0.value) }
            }
        case .pathRule(let pattern, let body):
            kind = .pathRules
            self.pattern = pattern
            self.body = body
        case .outputStyle(let body):
            kind = .outputStyles
            self.body = body
        case .commandPolicy(let body):
            kind = .commandPolicies
            self.body = body
        case .hook(let config):
            kind = .hooks
            hookEvent = config.event
            hookMatcher = config.matcher ?? ""
            body = config.command
            timeout = config.timeoutSeconds.map(String.init) ?? ""
        case .command(let description, let argumentHint, let body):
            kind = .commands
            self.description = description; self.argumentHint = argumentHint ?? ""; self.body = body
        case .subagent(let description, let instructions, let model, let veluneModel, let tools, let effort, let skills):
            kind = .nativeAgentDefinitions
            self.description = description; body = instructions; self.tools = tools.joined(separator: ", ")
            self.model = model ?? ""; self.veluneModel = veluneModel ?? ""
            modelSource = veluneModel != nil ? .velune : model != nil ? .native : .inherit
            self.effort = effort ?? ""; self.skills = skills
        }
    }

    var template: ResourceTemplate {
        let content: ResourceTemplateContent
        switch kind {
        case .userInstructions: content = .instructions(body: body)
        case .skills: content = .skill(files: skillFiles.map { TemplateSkillFile(path: $0.path, bytes: $0.encoded, executable: $0.executable) })
        case .mcpServers:
            var dictionary: [String: String] = [:]
            for pair in pairs where !pair.key.isEmpty { dictionary[pair.key] = pair.value }
            let cwd = cwd.trimmingCharacters(in: .whitespaces)
            content = .mcp(transport: isHTTP
                ? .http(url: url, headers: dictionary)
                : .stdio(command: command, args: arguments.split(separator: "\n").map(String.init), env: dictionary, cwd: cwd.isEmpty ? nil : cwd),
                timeoutSeconds: UInt32(timeout.trimmingCharacters(in: .whitespaces)))
        case .pathRules: content = .pathRule(pattern: pattern, body: body)
        case .outputStyles: content = .outputStyle(body: body)
        case .commandPolicies: content = .commandPolicy(body: body)
        case .hooks:
            let seconds = timeout.trimmingCharacters(in: .whitespaces)
            let matcher = resourceHookUsesMatcher(event: hookEvent) && !hookMatcher.isEmpty ? hookMatcher : nil
            content = .hook(config: CommandHook(event: hookEvent, matcher: matcher, command: body,
                                                timeoutSeconds: seconds.isEmpty ? nil : UInt32(seconds) ?? 0))
        case .commands:
            let hint = argumentHint.trimmingCharacters(in: .whitespaces)
            content = .command(description: description, argumentHint: hint.isEmpty ? nil : hint, body: body)
        case .nativeAgentDefinitions:
            let list = tools.split(whereSeparator: { $0 == "," || $0 == "\n" }).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
            let model = model.trimmingCharacters(in: .whitespaces)
            content = .subagent(description: description, instructions: body,
                                model: modelSource == .native && !model.isEmpty ? model : nil,
                                veluneModel: modelSource == .velune && !veluneModel.isEmpty ? veluneModel : nil,
                                tools: list, effort: effort.isEmpty ? nil : effort, skills: skills)
        }
        return ResourceTemplate(id: id, name: name.trimmingCharacters(in: .whitespaces), content: content)
    }
}

extension TemplateDraft {
    private var mcpTransport: TemplateMcpTransport {
        let dictionary = Dictionary(pairs.filter { !$0.key.isEmpty }.map { ($0.key, $0.value) }, uniquingKeysWith: { _, last in last })
        if isHTTP { return .http(url: url, headers: dictionary) }
        return .stdio(command: command, args: arguments.split(separator: "\n").map(String.init), env: dictionary, cwd: cwd.isEmpty ? nil : cwd)
    }

    /// The JSON text rules live in Rust so the three clients read and write the same shape.
    var mcpJSON: String { resourceMcpJson(transport: mcpTransport, timeoutSeconds: UInt32(timeout)) }

    mutating func applyMCPJSON(_ text: String) throws -> [String] {
        switch resourceMcpFromJson(text: text) {
        case .rejected(let reason): throw MCPJSONError.rejected(reason)
        case .parsed(let imported):
            if let serverName = imported.name, name.trimmingCharacters(in: .whitespaces).isEmpty { name = serverName }
            switch imported.transport {
            case .http(let url, let headers):
                isHTTP = true; self.url = url
                pairs = headers.sorted { $0.key < $1.key }.map { DraftKeyValue(key: $0.key, value: $0.value) }
            case .stdio(let command, let args, let env, let cwd):
                isHTTP = false; self.command = command
                arguments = args.joined(separator: "\n")
                pairs = env.sorted { $0.key < $1.key }.map { DraftKeyValue(key: $0.key, value: $0.value) }
                self.cwd = cwd ?? ""
            }
            timeout = imported.timeoutSeconds.map(String.init) ?? ""
            return imported.ignored
        }
    }
}

enum MCPJSONError: LocalizedError {
    case rejected(String)
    var errorDescription: String? {
        switch self {
        case .rejected(let reason): L10n.diagnostic(reason)
        }
    }
}
