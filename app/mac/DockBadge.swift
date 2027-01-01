import AppKit

/// The Dock badge has a single owner. Conversation attention and a pending quit both feed it,
/// so updating one never erases the other.
@MainActor final class DockBadge {
    static let shared = DockBadge()

    var attentionCount = 0 { didSet { apply() } }
    var quitPending = false { didSet { apply() } }

    private init() {}

    private func apply() {
        let label = quitPending ? L10n.text("待退出") : attentionCount > 0 ? String(attentionCount) : nil
        if NSApp.dockTile.badgeLabel != label { NSApp.dockTile.badgeLabel = label }
    }
}
