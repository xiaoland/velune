import AppKit
import VeluneBindings

struct ToolWindowLayout: Codable, Equatable {
    var tools: [ToolWindowKind: ToolWindowState] = [.list: ToolWindowState(place: .docked(.left)), .outline: ToolWindowState(place: .builtIn), .composer: ToolWindowState(place: .builtIn)]
    var collapsed: Set<DockSide> = []
    var sideChatPresentation: SideChatPresentation?
    var outlinePresentation: OutlinePresentation?
    var bottomHeight = 220.0
    var leftWidth: Double?
    var rightWidth: Double?
    var editorOnly: Set<DockSide>?

    subscript(kind: ToolWindowKind) -> ToolWindowState {
        get { tools[kind] ?? ToolWindowState(place: kind == .list ? .docked(.left) : .builtIn) }
        set { tools[kind] = newValue }
    }

    func isOpen(_ kind: ToolWindowKind) -> Bool {
        let state = self[kind]
        guard state.shown else { return false }
        return switch state.place {
        case .builtIn: false
        case .docked(let side): !collapsed.contains(side)
        case .window: true
        }
    }

    func tools(in side: DockSide) -> [ToolWindowKind] {
        collapsed.contains(side) ? [] : docked(in: side).filter { self[$0].shown }
    }

    func kept(in side: DockSide) -> [ToolWindowKind] {
        collapsed.contains(side) ? docked(in: side).filter { self[$0].shown && $0 != .composer } : tools(in: side)
    }

    func docked(in side: DockSide) -> [ToolWindowKind] {
        ToolWindowKind.allCases.filter { self[$0].place == .docked(side) }
    }

    func showsList(at place: ToolPlace) -> Bool { isOpen(.list) && self[.list].place == place }

    var sharesComposer: Bool { isOpen(.composer) }
    var panesHaveComposer: Bool { self[.composer].place == .builtIn }
    var isEditorOnly: Bool { editorOnly != nil }

    mutating func move(_ kind: ToolWindowKind, to place: ToolPlace) {
        self[kind].place = place
        show(kind)
    }

    mutating func show(_ kind: ToolWindowKind) {
        self[kind].shown = true
        if let side = self[kind].place.side { open(side) }
    }

    mutating func hide(_ kind: ToolWindowKind) {
        if let side = self[kind].place.side, tools(in: side) == [kind], kind != .composer {
            collapse(side)
        } else if kind == .composer {
            self[kind].place = .builtIn
        } else {
            self[kind].shown = false
        }
    }

    func isOpen(_ side: DockSide) -> Bool { !tools(in: side).isEmpty }

    mutating func collapse(_ side: DockSide) {
        collapsed.insert(side)
    }

    mutating func showArea(_ side: DockSide) {
        open(side)
        if docked(in: side).isEmpty { move(side.usualTool, to: .docked(side)) }
        else if tools(in: side).isEmpty { for kind in docked(in: side) { self[kind].shown = true } }
    }

    mutating func toggleArea(_ side: DockSide) {
        if isOpen(side) { collapse(side) } else { showArea(side) }
    }

    mutating func toggleEditorOnly() {
        if let editorOnly {
            collapsed.subtract(editorOnly)
            self.editorOnly = nil
            return
        }
        let open = Set(DockSide.allCases.filter { !tools(in: $0).isEmpty })
        guard !open.isEmpty else { return }
        collapsed.formUnion(open)
        editorOnly = open
    }

    static func forSingleConversation() -> ToolWindowLayout {
        var layout = ToolWindowLayout()
        layout[.list].shown = false
        layout[.agents].place = .docked(.left)
        layout[.agents].shown = true
        layout.collapsed.remove(.left)
        return layout
    }

    mutating func setWeights(_ weights: [ToolWindowKind: Double]) {
        for (kind, weight) in weights { self[kind].weight = weight }
    }

    func normalized() -> ToolWindowLayout {
        var layout = self
        if layout[.list].place == .builtIn { layout[.list].place = .docked(.left) }
        layout[.composer].shown = true
        return layout
    }

    private mutating func open(_ side: DockSide) {
        collapsed.remove(side)
        editorOnly = nil
    }

    static func migratingFloatingTools(_ tools: Any) -> [String: Any]? {
        guard var tools = tools as? [String: Any], var states = tools["tools"] as? [String: Any] else { return nil }
        var changed = false
        for (kind, value) in states {
            guard var state = value as? [String: Any] else { continue }
            let panel = state.removeValue(forKey: "panelFrame")
            if (state["place"] as? [String: Any])?["floating"] != nil {
                state["place"] = ["window": [String: Any]()]
                if let panel, !(panel is NSNull) { state["windowFrame"] = panel }
                changed = true
            } else if panel != nil { changed = true }
            states[kind] = state
        }
        guard changed else { return nil }
        tools["tools"] = states
        return tools
    }

    static func migratingFloatingTools(in data: Data) -> Data? {
        guard var object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let tools = object["tools"].flatMap(migratingFloatingTools) else { return nil }
        object["tools"] = tools
        return try? JSONSerialization.data(withJSONObject: object)
    }
}
