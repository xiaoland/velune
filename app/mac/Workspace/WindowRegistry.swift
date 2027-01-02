import AppKit
import OSLog
import Combine
import VeluneBindings

/// Models may outlive their native window. A transferred editor stays alive
/// until the destination consumes its seed, independently of the source.
@MainActor
final class ConversationWindowRegistry {
    private struct Entry { weak var model: ConversationWindowModel? }
    private var entries: [Entry] = []
    private var transfers: [UUID: EditorTab] = [:]

    func register(_ model: ConversationWindowModel) {
        entries.removeAll { $0.model == nil }
        entries.append(Entry(model: model))
    }

    var models: [ConversationWindowModel] { entries.compactMap(\.model) }
    var live: [ConversationWindowModel] { models.filter { !$0.closed } }

    func transfer(_ tab: EditorTab) { transfers[tab.id] = tab }
    func hasTransfer(_ id: UUID) -> Bool { transfers[id] != nil }
    func takeTransfer(_ id: UUID) -> EditorTab? { transfers.removeValue(forKey: id) }
}

extension ConversationWindowModel {
    static let registry = ConversationWindowRegistry()
    static var liveWindows: [ConversationWindowModel] { registry.live }

    static var readForegroundStore: ConversationStore? {
        guard NSApp?.isActive == true, let model = WorkspaceWindows.shared.commandTarget, !model.closed,
              let window = model.window, window.isVisible, window.isOnActiveSpace, !window.isMiniaturized else { return nil }
        return model.visibleConversation?.store
    }

    static func isConversationStoreVisible(_ store: ConversationStore) -> Bool {
        guard NSApp?.isHidden == false else { return false }
        return liveWindows.contains { model in
            if model.detached.hasVisibleComposerWindow(for: store) { return true }
            guard let native = model.window, native.isVisible, native.isOnActiveSpace, !native.isMiniaturized else { return false }
            return isConversationStoreSelected(store, in: model)
        }
    }

    static func isConversationStoreSelected(_ store: ConversationStore, in model: ConversationWindowModel) -> Bool {
        guard !model.closed else { return false }
        let paneIsSelected = model.orderedPanes.contains { pane in
            (pane.selected as? ConversationTab)?.store === store
        }
        let sheetIsSelected = model.sheetTab?.store === store || model.composerSheetTab?.store === store
        return paneIsSelected || sheetIsSelected
    }

    static func isConversationWindow(_ window: NSWindow) -> Bool {
        registry.models.contains { $0.window === window }
    }

    static func owning(detached window: NSWindow?) -> ConversationWindowModel? {
        (window as? ToolWindow)?.model
    }

    static func owning(window: NSWindow?) -> ConversationWindowModel? {
        guard let window = ChildPanel.commandWindow(for: window) else { return nil }
        return registry.models.first { $0.window === window }
    }

    static func owning(tab: UUID) -> ConversationWindowModel? {
        return registry.models.first { $0.pane(holding: tab) != nil || $0.artifactSheet?.id == tab || $0.sheetTab?.id == tab || $0.composerSheetTab?.id == tab }
    }
}
