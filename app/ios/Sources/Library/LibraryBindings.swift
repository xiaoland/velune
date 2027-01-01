import Foundation

/// The only place the library meets the generated bindings: wire types in, plain model values out.
extension LibraryKind {
    init(_ kind: RuntimeResourceKind) {
        switch kind {
        case .userInstructions: self = .instructions
        case .skills: self = .skills
        case .mcpServers: self = .mcp
        case .nativeAgentDefinitions: self = .subagents
        case .commands: self = .commands
        case .hooks: self = .hooks
        case .pathRules: self = .pathRules
        case .outputStyles: self = .outputStyles
        case .commandPolicies: self = .commandPolicies
        }
    }

    var wire: RuntimeResourceKind {
        switch self {
        case .instructions: .userInstructions
        case .skills: .skills
        case .mcp: .mcpServers
        case .subagents: .nativeAgentDefinitions
        case .commands: .commands
        case .hooks: .hooks
        case .pathRules: .pathRules
        case .outputStyles: .outputStyles
        case .commandPolicies: .commandPolicies
        }
    }

    var title: String {
        switch self {
        case .instructions: L10n.text("指令")
        case .skills: L10n.text("技能")
        case .mcp: L10n.text("MCP 服务器")
        case .subagents: L10n.text("子代理")
        case .commands: L10n.text("命令")
        case .hooks: L10n.text("Hook")
        case .pathRules: L10n.text("路径规则")
        case .outputStyles: L10n.text("输出风格")
        case .commandPolicies: L10n.text("命令审批")
        }
    }

    func editorTitle(creating: Bool) -> String {
        switch self {
        case .instructions: creating ? L10n.text("新建指令") : L10n.text("编辑指令")
        case .skills: creating ? L10n.text("新建技能") : L10n.text("编辑技能")
        case .mcp: creating ? L10n.text("新建 MCP 服务器") : L10n.text("编辑 MCP 服务器")
        case .subagents: creating ? L10n.text("新建子代理") : L10n.text("编辑子代理")
        case .commands: creating ? L10n.text("新建命令") : L10n.text("编辑命令")
        case .hooks: creating ? L10n.text("新建 Hook") : L10n.text("编辑 Hook")
        case .pathRules: creating ? L10n.text("新建路径规则") : L10n.text("编辑路径规则")
        case .outputStyles: creating ? L10n.text("新建输出风格") : L10n.text("编辑输出风格")
        case .commandPolicies: creating ? L10n.text("新建命令审批") : L10n.text("编辑命令审批")
        }
    }

    var symbol: String {
        switch self {
        case .instructions: "doc.text"
        case .skills: "wand.and.stars"
        case .mcp: "server.rack"
        case .subagents: "person.2"
        case .commands: "slash.circle"
        case .hooks: "bolt.horizontal.circle"
        case .pathRules: "doc.badge.gearshape"
        case .outputStyles: "textformat"
        case .commandPolicies: "checkmark.shield"
        }
    }
}

extension LibrarySync {
    init(_ state: ResourceSyncState) {
        switch state {
        case .notEnabled: self = .notEnabled
        case .unsupported(let reason): self = .unsupported(reason)
        case .synced: self = .synced
        case .pending: self = .pending
        case .drifted(let paths): self = .drifted(paths)
        case .missing(let paths): self = .missing(paths)
        }
    }

    var title: String {
        switch self {
        case .notEnabled: L10n.text("未启用")
        case .unsupported(let reason): L10n.diagnostic(reason)
        case .synced: L10n.text("已同步")
        case .pending: L10n.text("待同步")
        case .drifted: L10n.text("原生内容已被修改")
        case .missing: L10n.text("原生内容已被删除")
        }
    }
}

extension LibrarySummary {
    var title: String {
        switch self {
        case .notEnabled: L10n.text("未启用")
        case .synced: L10n.text("已同步")
        case .pending: L10n.text("待同步")
        case .attention: L10n.text("需处理")
        }
    }

    var symbol: String {
        switch self {
        case .notEnabled: "circle.dashed"
        case .synced: "checkmark.circle"
        case .pending: "arrow.triangle.2.circlepath"
        case .attention: "exclamationmark.triangle"
        }
    }
}

extension LibraryCatalog {
    init(_ snapshot: ResourceCatalogSnapshot) {
        self.init(
            items: snapshot.templates.map { LibraryItem(id: $0.id, name: $0.name, kind: LibraryKind($0.kind)) },
            runtimes: snapshot.runtimes.map { LibraryRuntime(id: $0.runtimeId, name: $0.name, kind: $0.kind) },
            unmanaged: snapshot.unmanaged.map { LibraryUnmanaged(runtimeID: $0.runtimeId, kind: LibraryKind($0.kind), path: $0.path) },
            states: snapshot.statuses.map { ($0.templateId, $0.runtimeId, LibrarySync($0.state)) })
    }
}

extension LibraryReport {
    init(_ report: TemplateApplyReport) {
        let parts = templateReportIncomplete(report: report)
        let outcome: LibraryOutcome
        switch report.outcome {
        case .create, .update, .unchanged: outcome = .done
        case .conflict(let unmanaged, let drifted): outcome = .conflict(paths: unmanaged + drifted)
        case .skipped, .failed, .partial, .notAttempted: outcome = .incomplete
        }
        // Parts without arguments may be core diagnostics, which have their own translation patterns.
        let text = parts.map { $0.args.isEmpty ? L10n.diagnostic($0.template) : L10n.text($0) }
        self.init(runtimeID: report.runtimeId, outcome: outcome,
                  detail: text.isEmpty ? nil : text.joined(separator: L10n.text("；")))
    }
}

extension Sequence where Element == LibraryIssue {
    /// One line per agent that did not fully take the change; nil when there is nothing to report.
    func message(runtimeName: (String) -> String) -> String? {
        let lines = compactMap { issue in
            issue.detail.map { L10n.text("{0}：{1}", runtimeName(issue.runtimeID), $0) }
        }
        return lines.isEmpty ? nil : lines.joined(separator: "\n")
    }
}

extension LibraryDraft {
    init(_ template: ResourceTemplate) {
        self.init(kind: .instructions)
        id = template.id; name = template.name
        switch template.content {
        case .instructions(let body): kind = .instructions; self.body = body
        case .skill(let files):
            kind = .skills
            skillFiles = files.map { LibrarySkillFile(path: $0.path, bytes: $0.bytes, executable: $0.executable) }
        case .mcp(let transport, let timeoutSeconds):
            kind = .mcp
            timeout = timeoutSeconds.map(String.init) ?? ""
            apply(transport)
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
            kind = .subagents
            self.description = description; body = instructions; self.tools = tools.joined(separator: ", ")
            self.model = model ?? ""; self.veluneModel = veluneModel ?? ""
            modelSource = veluneModel != nil ? .velune : model != nil ? .native : .inherit
            self.effort = effort ?? ""; self.skills = skills
        }
    }

    private mutating func apply(_ transport: TemplateMcpTransport) {
        switch transport {
        case .stdio(let command, let args, let env, let cwd):
            isHTTP = false
            self.command = command; arguments = args.joined(separator: "\n"); self.cwd = cwd ?? ""
            pairs = env.sorted { $0.key < $1.key }.map { LibraryKeyValue(key: $0.key, value: $0.value) }
        case .http(let url, let headers):
            isHTTP = true; self.url = url
            pairs = headers.sorted { $0.key < $1.key }.map { LibraryKeyValue(key: $0.key, value: $0.value) }
        }
    }

    private var transport: TemplateMcpTransport {
        let dictionary = Dictionary(pairs.filter { !$0.key.isEmpty }.map { ($0.key, $0.value) }, uniquingKeysWith: { _, last in last })
        let cwd = cwd.trimmingCharacters(in: .whitespaces)
        if isHTTP { return .http(url: url, headers: dictionary) }
        return .stdio(command: command, args: arguments.split(separator: "\n").map(String.init), env: dictionary, cwd: cwd.isEmpty ? nil : cwd)
    }

    private var timeoutSeconds: UInt32? { UInt32(timeout.trimmingCharacters(in: .whitespaces)) }

    var hookEvents: [String] { resourceHookEvents() }
    var matchesTools: Bool { resourceHookUsesMatcher(event: hookEvent) }

    var template: ResourceTemplate {
        let content: ResourceTemplateContent
        switch kind {
        case .instructions: content = .instructions(body: body)
        case .skills: content = .skill(files: skillFiles.map { TemplateSkillFile(path: $0.path, bytes: $0.encoded, executable: $0.executable) })
        case .mcp: content = .mcp(transport: transport, timeoutSeconds: timeoutSeconds)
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
        case .subagents:
            let list = tools.split(whereSeparator: { $0 == "," || $0 == "\n" }).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
            let model = model.trimmingCharacters(in: .whitespaces)
            let velune = veluneModel.trimmingCharacters(in: .whitespaces)
            content = .subagent(description: description, instructions: body,
                                model: modelSource == .native && !model.isEmpty ? model : nil,
                                veluneModel: modelSource == .velune && !velune.isEmpty ? velune : nil,
                                tools: list, effort: effort.isEmpty ? nil : effort, skills: skills)
        }
        return ResourceTemplate(id: id, name: name.trimmingCharacters(in: .whitespaces), content: content)
    }

    /// The JSON text rules live in Rust so every client reads and writes the same shape.
    var mcpJSON: String { resourceMcpJson(transport: transport, timeoutSeconds: timeoutSeconds) }

    /// Applies edited JSON to the structured fields. Returns the keys Rust ignored, or the reason it refused.
    mutating func applyMCPJSON(_ text: String) -> Result<[String], LibraryReadFailure> {
        switch resourceMcpFromJson(text: text) {
        case .rejected(let reason): return .failure(LibraryReadFailure(message: L10n.diagnostic(reason)))
        case .parsed(let imported):
            if let serverName = imported.name, name.trimmingCharacters(in: .whitespaces).isEmpty { name = serverName }
            apply(imported.transport)
            timeout = imported.timeoutSeconds.map(String.init) ?? ""
            return .success(imported.ignored)
        }
    }
}
