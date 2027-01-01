import Combine
import Foundation

/// A device preference shared by all workspaces, independent of each window's pane layout.
@MainActor
final class WorkspaceToolbarSettings {
    static let shared = WorkspaceToolbarSettings(defaults: .standard)
    private static let splitKey = "workspaceToolbarShowsSplit"
    private let defaults: UserDefaults

    @Published var showsSplit: Bool {
        didSet { defaults.set(showsSplit, forKey: Self.splitKey) }
    }

    init(defaults: UserDefaults) {
        self.defaults = defaults
        showsSplit = defaults.bool(forKey: Self.splitKey)
    }
}
