import Foundation

enum ToolWindowKind: String, CaseIterable, Codable, CodingKeyRepresentable {
    case list, outline, composer, agents, backgroundTasks

    var title: String {
        switch self {
        case .list: L10n.text("会话列表")
        case .outline: L10n.text("会话大纲")
        case .composer: L10n.text("输入区")
        case .agents: L10n.text("关联代理")
        case .backgroundTasks: L10n.text("后台任务")
        }
    }

    var panel: ConversationPanel? { ConversationPanel.allCases.first { $0.tool == self } }
}

extension ConversationPanel {
    var tool: ToolWindowKind {
        switch self {
        case .outline: .outline
        case .agents: .agents
        case .tasks: .backgroundTasks
        }
    }
}

enum DockSide: String, CaseIterable, Codable {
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

enum ToolPlace: RawRepresentable, Codable, Equatable {
    case builtIn
    case docked(DockSide)

    var side: DockSide? {
        if case .docked(let side) = self { side } else { nil }
    }

    var rawValue: String { side?.rawValue ?? "builtIn" }

    init?(rawValue: String) {
        if rawValue == "builtIn" { self = .builtIn }
        else if let side = DockSide(rawValue: rawValue) { self = .docked(side) }
        else { return nil }
    }
}

struct ToolChoice {
    let place: ToolPlace
    let title: String

    static func all(for kind: ToolWindowKind) -> [Self] {
        let sides: [DockSide] = kind == .composer ? [.bottom, .left, .right] : DockSide.allCases
        let docked = sides.map { Self(place: .docked($0), title: L10n.text("停靠在{value}", $0.title)) }
        if kind == .list { return docked }
        return [Self(place: .builtIn, title: kind == .composer ? L10n.text("在每个面板中") : L10n.text("弹出"))] + docked
    }
}

struct ToolWindowState: Codable, Equatable {
    var place: ToolPlace
    var shown = true
    var weight = 1.0
}

/// A tool hidden among its neighbours keeps its place. Collapsing an area
/// keeps the whole set together, including a shared composer.
struct ToolWindowLayout: Codable, Equatable {
    static let defaultHeight = 220.0
    static let minimumHeight = 184.0
    private var tools: [ToolWindowKind: ToolWindowState] = [:]
    private(set) var collapsed: Set<DockSide> = []
    private(set) var editorOnly: Set<DockSide>?
    var bottomHeight = defaultHeight
    var leftWidth: Double?
    var rightWidth: Double?

    func width(in side: DockSide) -> Double {
        switch side {
        case .left: leftWidth ?? 270
        case .right: rightWidth ?? 350
        case .bottom: 0
        }
    }

    subscript(kind: ToolWindowKind) -> ToolWindowState {
        get {
            if let state = tools[kind] { return state }
            return switch kind {
            case .list: ToolWindowState(place: .docked(.left))
            case .composer: ToolWindowState(place: .builtIn)
            default: ToolWindowState(place: .docked(.right), shown: false)
            }
        }
        set { tools[kind] = newValue }
    }

    func tools(in side: DockSide) -> [ToolWindowKind] {
        guard !collapsed.contains(side) else { return [] }
        return ToolWindowKind.allCases.filter { self[$0].place.side == side && self[$0].shown }
    }

    func isOpen(_ side: DockSide) -> Bool { !tools(in: side).isEmpty }

    func isOpen(_ kind: ToolWindowKind) -> Bool {
        guard let side = self[kind].place.side else { return false }
        return self[kind].shown && !collapsed.contains(side)
    }

    var valid: Bool {
        self[.list].place != .builtIn && self[.composer].shown &&
            bottomHeight >= Self.minimumHeight && tools.values.allSatisfy { $0.weight > 0 } &&
            (220...380).contains(width(in: .left)) && (290...400).contains(width(in: .right))
    }

    mutating func move(_ kind: ToolWindowKind, to place: ToolPlace) {
        self[kind].place = place
        show(kind)
    }

    mutating func show(_ kind: ToolWindowKind) {
        self[kind].shown = true
        if let side = self[kind].place.side {
            collapsed.remove(side)
            editorOnly = nil
        }
    }

    mutating func toggle(_ kind: ToolWindowKind) {
        guard isOpen(kind), let side = self[kind].place.side else { show(kind); return }
        if tools(in: side).count == 1 { collapsed.insert(side) }
        else { self[kind].shown = false }
    }

    mutating func toggleArea(_ side: DockSide) {
        if isOpen(side) {
            collapsed.insert(side)
            return
        }
        collapsed.remove(side)
        editorOnly = nil
        if !isOpen(side) {
            let first = ToolWindowKind.allCases.first { self[$0].place.side == side }
            move(first ?? side.usualTool, to: .docked(side))
        }
    }

    mutating func toggleEditorOnly() {
        if let editorOnly {
            collapsed.subtract(editorOnly)
            self.editorOnly = nil
        } else {
            let open = Set(DockSide.allCases.filter { isOpen($0) })
            guard !open.isEmpty else { return }
            collapsed.formUnion(open)
            editorOnly = open
        }
    }
}
