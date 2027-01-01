import Combine
import Foundation

enum ToolbarButton: String, CaseIterable, Identifiable {
    case reload, outline, subAgents, backgroundTasks, pin, split, problems

    static let hiddenByDefault: Set<Self> = [.split]

    var id: String { rawValue }

    var title: String {
        switch self {
        case .reload: L10n.text("重新读取")
        case .outline: L10n.text("会话大纲")
        case .subAgents: L10n.text("协作 Agent")
        case .backgroundTasks: L10n.text("后台任务")
        case .pin: L10n.text("保持在最前面")
        case .split: L10n.text("拆分")
        case .problems: L10n.text("问题")
        }
    }

    var symbol: String {
        switch self {
        case .reload: "arrow.clockwise"
        case .outline: "list.bullet"
        case .subAgents: "person.2"
        case .backgroundTasks: "terminal"
        case .pin: "pin"
        case .split: "rectangle.split.2x1"
        case .problems: "exclamationmark.triangle"
        }
    }
}

@MainActor final class ToolbarSettings: ObservableObject {
    static let shared = ToolbarSettings()

    private static let orderKey = "toolbarButtonOrder"
    private static let hiddenKey = "toolbarButtonsHidden"

    @Published private(set) var order: [ToolbarButton]
    @Published private(set) var hidden: Set<ToolbarButton>

    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        let saved = (defaults.stringArray(forKey: Self.orderKey) ?? []).compactMap(ToolbarButton.init(rawValue:))
        var seen = Set<ToolbarButton>()
        order = (saved + ToolbarButton.allCases).filter { seen.insert($0).inserted }
        hidden = defaults.stringArray(forKey: Self.hiddenKey).map {
            Set($0.compactMap(ToolbarButton.init(rawValue:)))
        } ?? ToolbarButton.hiddenByDefault
    }

    var isDefault: Bool { hidden == ToolbarButton.hiddenByDefault && order == ToolbarButton.allCases }

    var shown: [ToolbarButton] { order.filter { !hidden.contains($0) } }

    func isShown(_ button: ToolbarButton) -> Bool { !hidden.contains(button) }

    func setShown(_ button: ToolbarButton, _ shown: Bool) {
        if shown { hidden.remove(button) } else { hidden.insert(button) }
        save()
    }

    func move(_ button: ToolbarButton, by offset: Int) {
        guard let index = order.firstIndex(of: button), order.indices.contains(index + offset) else { return }
        var next = order
        next.remove(at: index)
        next.insert(button, at: index + offset)
        order = next
        save()
    }

    func reset() {
        order = ToolbarButton.allCases
        hidden = ToolbarButton.hiddenByDefault
        save()
    }

    private func save() {
        defaults.set(order.map(\.rawValue), forKey: Self.orderKey)
        defaults.set(hidden.map(\.rawValue).sorted(), forKey: Self.hiddenKey)
    }
}
