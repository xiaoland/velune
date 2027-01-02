import AppKit
import OSLog
import Combine
import VeluneBindings

@MainActor
final class WindowSheets: ObservableObject {
    @Published fileprivate(set) var artifact: ArtifactTab?
    @Published fileprivate(set) var conversation: ConversationTab?
    @Published fileprivate(set) var composer: ConversationTab?
    @MainActor final class Preview {
        weak var origin: NSView?
        weak var previousControl: NSView?
        let source: ConversationTab?

        init(origin: NSView, source: ConversationTab?) {
            self.origin = origin
            previousControl = origin.window?.focusedControl
            self.source = source
        }
    }
    fileprivate(set) var preview: Preview?
    fileprivate(set) var size = CGSize(width: 760, height: 640)
}

extension ConversationWindowModel {
    var artifactSheet: ArtifactTab? { sheets.artifact }
    var sheetTab: ConversationTab? { sheets.conversation }
    var composerSheetTab: ConversationTab? { sheets.composer }
    var sheetSize: CGSize { sheets.size }

    func openSideChat(from source: ConversationTab? = nil) {
        let source = source ?? commandTab
        let device = source.store.device
        if let id = source.store.loadedConversationID, device.sideChats[id] != nil {
            return openSideChat(on: device.address(of: id))
        }
        guard let target = composerContext(for: source).sideChatTarget else { return }
        openSideChat(target, presentation: sideChatPresentation, parent: source.id)
    }

    func openSideChat(on address: ConversationAddress) {
        backgroundConversations.cancelSideChat()
        let device = address.device
        let conversationID = address.conversationID
        let source = conversationTabs.first { $0.store.loadedAddress == address }
        if let side = device.sideChats[conversationID] {
            let context = SideChatTarget(source: address,
                                         title: device.conversations.first { $0.id == conversationID }?.title ?? L10n.text("会话"),
                                         opening: .resume(id: side.sideChatId, runtimeID: side.runtimeId), choice: side.choice)
            // Keep unrelated editors in place when returning from a background row.
            let presentation: SideChatPresentation = source == nil ? .sheet : sideChatPresentation
            return openSideChat(context, presentation: presentation, parent: source?.id)
        }
        if let context = source?.store.sideChatTarget {
            return openSideChat(context, presentation: .sheet, parent: nil)
        }
        backgroundConversations.resolveSideChat(makeTab(opening: address)) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let target): openSideChat(target, presentation: .sheet, parent: nil)
            case .failure(let error): list.presentOperationNotice(error.localizedDescription, source: L10n.text("打开侧聊"))
            }
        }
    }

    private func openSideChat(_ target: SideChatTarget, presentation: SideChatPresentation, parent: UUID?) {
        let tab: ConversationTab
        if let existing = conversationTabs.first(where: {
            $0.store.sideChatContext?.source == target.source
        }) { tab = existing }
        else {
            tab = ConversationTab(sideChat: target)
        }
        tab.sideChatParentID = parent
        presentSideChat(tab, as: presentation)
    }

    func presentSideChat(_ tab: ConversationTab, as presentation: SideChatPresentation) {
        if presentation == .sheet, sheetTab === tab { return tab.composer.focusWhenShown() }
        if presentation == .split, let pane = pane(holding: tab.id) { selectTab(tab.id); focus(pane.id); return }
        let previousEditor = tab.composer.textView
        if sheetTab === tab { sheets.conversation = nil }
        if let pane = pane(holding: tab.id) {
            if tabCount == 1 { insertTab(makeTab(opening: nil), in: pane.id) }
            _ = detach(tab.id, emptying: .keep)
        }
        switch presentation {
        case .sheet: presentInSheet(tab)
        case .split:
            let source = tab.sideChatParentID.flatMap { pane(holding: $0)?.id } ?? focusedPaneID
            addPane(with: tab, beside: source, edge: .trailing)
        }
        focusConversation(tab)
        tab.composer.focusWhenShown(replacing: previousEditor)
    }

    func closeSideChats(from source: UUID) {
        for window in Self.liveWindows {
            for tab in window.conversationTabs where tab.sideChatParentID == source {
                if window.sheetTab === tab { window.closeSheet() }
                else { window.closeTab(tab.id) }
            }
        }
    }

    func openInSheet(_ address: ConversationAddress) {
        if select(showing: address) { return }
        presentInSheet(makeTab(opening: address))
    }

    var isSheetPreview: Bool { sheets.preview != nil }
    var sheetPreviewOrigin: NSView? { sheets.preview?.origin }
    var sheetPreviewPreviousControl: NSView? { sheets.preview?.previousControl }
    var sheetPreviewSource: ConversationTab? { sheets.preview?.source }

    func previewConversation(_ address: ConversationAddress, resolved: Conversation? = nil, from origin: NSView) {
        guard !address.device.isShuttingDown, !address.device.authenticationRunning else { return }
        let existing = Self.liveWindows.lazy.compactMap { $0.tab(showing: address)?.1 }.first
        presentPreview(from: origin, borrowing: existing) { makeTab(opening: address, resolved: resolved) }
    }

    func previewSideChat(_ side: SideChatActivity, on device: DeviceStore, from origin: NSView) {
        let address = device.address(of: side.parentConversationId)
        guard !device.isShuttingDown, !device.authenticationRunning,
              device.sideChats[side.parentConversationId]?.sideChatId == side.sideChatId else { return }
        let existing = Self.liveWindows.lazy.flatMap { $0.conversationTabs }.first {
            guard let context = $0.store.sideChatContext, context.source == address else { return false }
            if case .resume(let id, _) = context.opening { return id == side.sideChatId }
            return $0.store.loadedConversationID == side.sideChatId
        }
        presentPreview(from: origin, borrowing: existing) {
            ConversationTab(sideChat: SideChatTarget(source: address,
                title: device.conversations.first { $0.id == side.parentConversationId }?.title ?? L10n.text("会话"),
                opening: .resume(id: side.sideChatId, runtimeID: side.runtimeId), choice: side.choice))
        }
    }

    private func presentPreview(from origin: NSView, borrowing source: ConversationTab?, makeTab: () -> ConversationTab) {
        guard sheetTab == nil, origin.window?.attachedSheet == nil else { return }
        let tab = source.map { ConversationTab(activeStore: $0.store) } ?? makeTab()
        if let source {
            source.activate()
            tab.composer = source.composer
        }
        sheets.preview = .init(origin: origin, source: source)
        presentInSheet(tab)
    }

    private func presentInSheet(_ tab: ConversationTab) {
        closeSheet()
        if let content = (sheetPreviewOrigin?.window ?? window)?.contentLayoutRect.size {
            sheets.size = CGSize(width: min(max(content.width * 0.8, 560), max(content.width - 40, 560)),
                               height: min(max(content.height * 0.85, 480), max(content.height - 40, 480)))
        }
        tab.activate()
        sheets.conversation = tab
        focusConversation(tab)
    }

    func closeSheet() {
        guard let tab = sheetTab else { return }
        let isPreview = isSheetPreview
        let borrowed = sheets.preview?.source != nil
        sheets.conversation = nil
        sheets.preview = nil
        closeSideChats(from: tab.id)
        if !borrowed { tab.close() }
        else { tab.finishMessageEditing() }
        if isPreview { endPreviewFocus() }
        else { focusConversation(focused) }
    }

    func openComposerSheet(_ address: ConversationAddress) {
        closeComposerSheet()
        let tab = makeTab(opening: address)
        tab.activate()
        tab.composer.focusWhenShown()
        sheets.composer = tab
    }

    func closeComposerSheet() {
        guard let tab = composerSheetTab else { return }
        sheets.composer = nil
        tab.close()
    }

    func openComposerSheetConversation() {
        guard let address = composerSheetTab?.store.selectedAddress else { return }
        closeComposerSheet()
        openInNewTab(address)
    }

    func openArtifact(_ document: ArtifactDocument) {
        for owner in Self.liveWindows where owner.application === application {
            if let tab = owner.allTabs.compactMap({ $0 as? ArtifactTab }).first(where: { $0.document.id == document.id }) {
                owner.selectTab(tab.id)
                if owner !== self { owner.bringWindowToFront() }
                return
            }
            if owner.artifactSheet?.document.id == document.id {
                if owner !== self { owner.bringWindowToFront() }
                return
            }
        }
        sheets.artifact = ArtifactTab(document: document)
    }
    func closeArtifactSheet() { sheets.artifact = nil }
    func moveArtifactSheetToTab() {
        guard let tab = artifactSheet else { return }
        sheets.artifact = nil
        insertTab(tab)
    }
    func moveArtifactSheetToWindow(at point: NSPoint? = nil) {
        guard let tab = artifactSheet, openWorkspaceWindow != nil else { return }
        sheets.artifact = nil
        hand(tab, toNewWindowIn: newWindowFrame(size: CGSize(width: 820, height: 600), at: point))
    }

    func moveSheetToTab() {
        guard let tab = sheetTab else { return }
        if let source = sheets.preview?.source {
            closeSheet()
            guard let owner = Self.owning(tab: source.id) else { return }
            owner.selectTab(source.id)
            if owner !== self { owner.bringWindowToFront() }
            return
        }
        if isSheetPreview, window == nil {
            if let owner = Self.liveWindows.first(where: { $0.kind == .workspace && $0.window?.attachedSheet == nil && $0.window != nil }) {
                clearPreviewPresentation()
                sheets.conversation = nil
                owner.insertTab(tab)
                owner.bringWindowToFront()
            } else { moveSheetToNewWindow() }
            return
        }
        clearPreviewPresentation()
        sheets.conversation = nil
        insertTab(tab, at: afterShownTab)
        noteSelected(tab)
    }

    func moveSheetToNewWindow() {
        guard let tab = sheetTab, openWorkspaceWindow != nil else { return }
        if let source = sheets.preview?.source {
            closeSheet()
            guard let owner = Self.owning(tab: source.id) else { return }
            if owner.canMoveTabToNewWindow { owner.moveToNewWindow(source.id) }
            else {
                owner.selectTab(source.id)
                if owner !== self { owner.bringWindowToFront() }
            }
            return
        }
        clearPreviewPresentation()
        sheets.conversation = nil
        hand(tab, toNewWindowIn: newWindowFrame(size: sheetSize, at: nil))
    }

    private func clearPreviewPresentation() {
        guard isSheetPreview else { return }
        sheets.preview = nil
        endPreviewFocus()
    }
}
