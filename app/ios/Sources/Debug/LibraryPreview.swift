#if DEBUG
import Foundation

/// Run with --preview-side-chat --preview-library. One empty host and one offline host with a cached instruction.
@MainActor
enum LibraryPreview {
    static func catalog(peer: String) -> LibraryCatalog {
        guard peer != "preview-windows" else { return LibraryCatalog() }
        let items: [LibraryItem] = [
            .init(id: "review", name: "代码评审", kind: .instructions),
            .init(id: "long", name: "移动端发布前检查与多设备兼容性回归清单（含离线恢复）", kind: .instructions),
            .init(id: "docs", name: "文档协作", kind: .instructions),
            .init(id: "bug", name: "复现问题", kind: .instructions),
            .init(id: "verify", name: "verify-release", kind: .skills),
            .init(id: "git", name: "Git", kind: .mcp),
            .init(id: "tests", name: "tester", kind: .subagents),
            .init(id: "brief", name: "brief", kind: .commands),
        ]
        return LibraryCatalog(
            items: items,
            runtimes: [.init(id: "codex", name: "Codex", kind: "codex"),
                       .init(id: "claude", name: "Claude Code", kind: "claude"),
                       .init(id: "pi", name: "Pi", kind: "pi")],
            unmanaged: [.init(runtimeID: "codex", kind: .skills, path: "skills/test/SKILL.md")],
            states: [("review", "codex", .synced), ("long", "codex", .pending),
                     ("docs", "claude", .drifted(["CLAUDE.md"])), ("git", "codex", .synced)]
        )
    }

    static func draft(for item: LibraryItem) -> LibraryDraft {
        var draft = LibraryDraft(kind: item.kind)
        draft.name = item.name
        draft.id = item.id
        draft.body = "先确认改动影响的用户路径，再检查失败后的恢复方式。\n\n按影响范围列出问题，附上复现步骤和建议。\n每条建议只解决一个问题。"
        draft.description = "检查关键流程并记录复现步骤。"
        draft.command = "uvx"
        draft.arguments = "mcp-server-git"
        if item.kind == .skills {
            draft.skillFiles = [.init(path: "SKILL.md", text: draft.body),
                                .init(path: "references/checklist.md", text: draft.description)]
        }
        return draft
    }

    static let rule = AssemblyRule(
        id: "default", name: "默认审查",
        condition: .init(project: nil, agentKind: nil, provider: nil, model: nil, device: nil),
        effect: .enable, templateIds: ["review"])

    struct ModelCatalog {
        private var failOnce = true

        mutating func models(_ runtime: String) throws -> [RuntimeModel] {
            if runtime == "pi" { return [] }
            if runtime == "claude", failOnce {
                failOnce = false
                throw URLError(.timedOut)
            }
            let catalog = (1...42).map { index in
                RuntimeModel(selection: .native(providerId: nil, modelId: "release-\(index)"),
                             name: index < 3 ? "代码评审" : "项目助手 \(index)", reasoningEfforts: [])
            }
            return catalog + [catalog[0]]
        }
    }
}
#endif
