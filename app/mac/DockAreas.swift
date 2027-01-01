import AppKit
import VeluneBindings

enum ToolWindowKind: String, Codable, CodingKeyRepresentable, CaseIterable {
    case list, outline, composer, agents = "subAgents"
    case backgroundTasks
    case sessionInfo

    var title: String {
        switch self {
        case .list: L10n.text("会话列表")
        case .outline: L10n.text("会话大纲")
        case .composer: L10n.text("输入区")
        case .agents: L10n.text("协作 Agent")
        case .backgroundTasks: L10n.text("后台任务")
        case .sessionInfo: L10n.text("会话信息")
        }
    }
}

enum DockSide: String, Codable, CaseIterable {
    case left, right, bottom

    var title: String {
        switch self {
        case .left: L10n.text("左侧")
        case .right: L10n.text("右侧")
        case .bottom: L10n.text("底部")
        }
    }

    var usualTool: ToolWindowKind {
        switch self {
        case .left: .list
        case .right: .outline
        case .bottom: .composer
        }
    }
}

enum ToolPlace: Codable, Hashable {
    case builtIn
    case docked(DockSide)
    case window

    var side: DockSide? {
        if case .docked(let side) = self { side } else { nil }
    }
}

struct ToolWindowState: Codable, Equatable {
    var place: ToolPlace
    var shown = true
    var weight = 1.0
    var windowFrame: ToolFrame?
    var pinned = false
}

enum ToolChoice: Hashable {
    case place(ToolPlace)
    case outline(OutlinePresentation)

    static func all(for kind: ToolWindowKind) -> [(choice: ToolChoice, title: String)] {
        let docked: [(ToolChoice, String)] = (kind == .composer ? [DockSide.bottom, .left, .right] : DockSide.allCases)
            .map { (.place(.docked($0)), L10n.text("停靠在{value}", $0.title)) }
        let detached: [(ToolChoice, String)] = [(.place(.window), L10n.text("独立窗口"))]
        return switch kind {
        case .list: docked + detached
        case .outline: [(.outline(.popover), L10n.text("弹出")), (.outline(.inPlace), L10n.text("就地折叠"))] + docked + detached
        case .composer: [(.place(.builtIn), L10n.text("在每个面板中"))] + docked + detached
        case .agents, .backgroundTasks: [(.place(.builtIn), L10n.text("弹出"))] + docked + detached
        case .sessionInfo: docked + detached
        }
    }
}
