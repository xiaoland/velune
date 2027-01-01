import AppKit
import OSLog
import Combine
import VeluneBindings

@MainActor
struct ClosedTabs {
    struct Target: Equatable {
        var device: String?
        var conversation: String?
        var tabID: UUID
        var paneID: UUID
        var index: Int
        var layout: PaneLayout
        var creation: Conversation?
        var artifact: ArtifactDocument?
    }
    private var entries: [Target] = []

    mutating func remember(_ tab: EditorTab, in pane: Pane, layout: PaneLayout, lastConversation: String?) {
        guard let index = pane.tabs.firstIndex(where: { $0.id == tab.id }) else { return }
        let conversation = tab as? ConversationTab
        guard conversation?.store.isSideChat != true else { return }
        var target = conversation?.store.isUnsentConversation == true ? nil : conversation?.store.selectedConversationID ?? lastConversation
        if target.map(ConversationStore.isDraftConversation) == true { target = nil }
        entries.append(Target(device: conversation?.store.device.peerID, conversation: target,
                                          tabID: tab.id, paneID: pane.id, index: index,
                                          layout: layout, creation: conversation?.store.unsentConversation,
                                          artifact: (tab as? ArtifactTab)?.document))
        if entries.count > 25 { entries.removeFirst() }
    }

    func containsRestorable(_ device: (Target) -> DeviceStore?) -> Bool {
        entries.contains { device($0) != nil }
    }

    mutating func takeLast(_ device: (Target) -> DeviceStore?) -> (Target, DeviceStore)? {
        while let entry = entries.popLast() {
            if let device = device(entry) { return (entry, device) }
        }
        return nil
    }
}

extension ConversationWindowModel {
    func closeTab(_ id: UUID) {
        guard let pane = pane(holding: id), let closing = pane.tabs.first(where: { $0.id == id }) else { return }
        closedTabs.remember(closing, in: pane, layout: layout, lastConversation: tabConversations[id])
        let navigating = id == focusedEditor.id && tabCount > 1 && focusedEditor is ConversationTab
        if navigating, !tools.panesHaveComposer { drafts(for: focused.store.device).checkpoint() }
        closeSideChats(from: id)
        guard let tab = detach(id, emptying: .close) else { return }
        tab.close()
        if navigating, let next = focusedEditor as? ConversationTab {
            navigateComposer(to: next.store.loadedConversationID ?? "tab:\(next.id)", tab: next, checkpointPrevious: false)
        }
    }

    func reopenClosedTab() {
        guard let (target, device) = closedTabs.takeLast(restorationDevice) else { return }
        if let id = target.conversation, select(showing: device.address(of: id)) { return }
        let tab: EditorTab
        if let artifact = target.artifact { tab = ArtifactTab(id: target.tabID, document: artifact) }
        else {
            let store = ConversationStore(device: device)
            tab = ConversationTab(id: target.tabID, store: store, start: .restoring(
                conversationID: target.conversation, draft: target.creation))
        }
        if workspace.groups[target.paneID] != nil { insertTab(tab, in: target.paneID, at: target.index) }
        else {
            let currentIDs = Set(layout.paneIDs)
            let original = target.layout.paneIDs.filter { !currentIDs.contains($0) && $0 != target.paneID }
                .reduce(target.layout) { $0.removing($1) ?? $0 }
            insert(tab) { layout in
                if !layout.restoreGroup(target.paneID, with: tab.id, grid: original) {
                    layout.addGroup(target.paneID, with: tab.id, edge: .trailing)
                }
            }
        }
        selectTab(tab.id)
    }

    private func restorationDevice(for target: ClosedTabs.Target) -> DeviceStore? {
        let device: DeviceStore
        if let peer = target.device {
            guard let remote = hub?.store(for: peer) else { return nil }
            device = remote
        } else {
            device = application
        }
        if let id = target.conversation, device.directory.deletedIDs.contains(id) { return nil }
        return device
    }

    var canReopenClosedTab: Bool { closedTabs.containsRestorable(restorationDevice) }

    func closeOtherTabs(_ id: UUID) {
        guard let pane = pane(holding: id) else { return }
        for tab in pane.tabs where tab.id != id { closeTab(tab.id) }
    }

    func closePane(_ id: UUID) {
        guard isSplit, let group = workspace.groups[id] else { return }
        for tab in group.tabs { closeSideChats(from: tab) }
        guard isSplit, let closing = workspace.groups[id]?.tabs.compactMap({ editors[$0] }) else { return }
        removePane(id)
        for tab in closing {
            forgetTab(tab.id)
            tab.close()
        }
    }
}
