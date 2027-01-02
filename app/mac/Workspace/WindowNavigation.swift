import AppKit
import OSLog
import Combine
import VeluneBindings

extension ConversationWindowModel {
    func openAgentURI(_ uri: String) {
        agentURI.resolve(uri, on: list.device) { [weak self] id in self?.openOnListDevice(id) }
    }

    func openOnListDevice(_ id: String) {
        open(list.device.address(of: id))
    }

    func openUnqualifiedLink(_ id: String) {
        open(resolveLink(id))
    }

    func resolveLink(_ id: String) -> ConversationAddress {
        (aggregated.device(of: id)?.store ?? application).address(of: id)
    }

    func open(_ address: ConversationAddress, resolved: Conversation? = nil, inNewTab: Bool = false) {
        if selectAcrossWindows(showing: address) { return }
        let conversationID = address.conversationID
        guard !inNewTab, hasConversationFocus, !focused.store.isSideChat, focused.store.device === address.device else {
            openInNewTab(address, resolved: resolved)
            return
        }
        if let resolved, resolved.id == conversationID, focused.store.conversation(id: conversationID) == nil {
            focused.store.rememberOffListConversation(resolved)
        }
        focused.store.openLinkedConversation(id: conversationID)
    }

    static func openNotificationConversation(_ conversationID: String, application: DeviceStore) -> ConversationWindowModel? {
        let windows = liveWindows.filter { $0.canShow(application) }
        let existing = windows.first { $0.tab(showing: application.address(of: conversationID)) != nil }
        guard let target = existing ?? windows.first(where: { $0.focused.store === application.focusedConversation }) ?? windows.first else { return nil }
        target.openInNewTab(application.address(of: conversationID))
        return target
    }

    func canShow(_ store: DeviceStore) -> Bool {
        if application === store { return true }
        return kind == .workspace && (hub?.peerID(of: store) != nil || aggregated.devices.contains { $0.store === store })
    }

    static func openWorkspaceWindow() -> ConversationWindowModel? {
        liveWindows.first { $0.kind == .workspace && !$0.closed }
    }

    func showDevice(_ peerID: String) {
        aggregated.setFilter(.peer(peerID))
    }

    func focusNotificationTarget(_ conversationID: String) {
        if focused.store.device.waitingConversationIDs.contains(conversationID) { focused.focusInteraction() }
        else { composer(for: focused).focusWhenShown() }
    }

    func openInNewTab(_ address: ConversationAddress? = nil, resolved: Conversation? = nil) {
        if let address, select(showing: address) { return }
        insertTab(makeTab(opening: address, resolved: resolved), at: afterShownTab)
        noteSelected(focusedEditor)
    }

    func openLinked(_ conversationID: String, from tab: ConversationTab, opening: LinkedConversationOpening? = nil) {
        if tab.store.isSideChat { openInNewTab(tab.store.device.address(of: conversationID)); return }
        let opening = opening ?? application.linkedConversationOpening
        let sameCohubRuntime = tab.store.device.enabledRuntimeInstances.contains { runtime in
            runtime.typeId == .cohub && runtime.id == tab.store.loadedConversationRuntimeID
                && conversationID.hasPrefix(runtime.id + ":")
        }
        let nativeRelation = tab.store.loadedParentConversationID == conversationID
            || tab.store.subAgents.contains { $0.id == conversationID }
            || sameCohubRuntime
        let target = nativeRelation ? tab.store.device.address(of: conversationID) : resolveLink(conversationID)
        if tab === sheetTab {
            if opening == .currentTab || opening == .sheet { return tab.store.openLinkedConversation(id: conversationID) }
            closeSheet()
        }
        switch opening {
        case .currentTab: tab.store.openLinkedConversation(id: conversationID)
        case .newTab: openInNewTab(target)
        case .sheet: openInSheet(tab.store.device.address(of: conversationID))
        case .newWindow: openInNewWindow(target)
        }
    }

    func resumeFromList(_ address: ConversationAddress) {
        if let shown = Self.liveWindows.lazy.filter({ $0.canShow(address.device) }).compactMap({ $0.tab(showing: address)?.1 }).first {
            guard shown.store.canResume else { return list.presentOperationNotice(L10n.text("此会话当前不能继续"), source: L10n.text("继续会话")) }
            return shown.store.continueTurn()
        }
        backgroundConversations.resume(makeTab(opening: address)) { [weak self] problem in
            self?.list.presentOperationNotice(problem, source: L10n.text("继续会话"))
        }
    }

    func openFork(adopting result: SnapshotResult, device: DeviceStore, from sourceID: UUID? = nil,
                  opening: ForkConversationOpening = .preferred) {
        guard let id = result.snapshot?.conversation.id else { return }
        if select(showing: device.address(of: id)) { return }
        let store = ConversationStore(device: device)
        let tab = ConversationTab(store: store, start: .adopt(result))
        let sourcePane = sourceID.flatMap { pane(holding: $0) }
        switch opening {
        case .newWindow:
            hand(tab, toNewWindowIn: newWindowFrame(size: nil, at: nil))
            return
        case .rightSplit:
            addPane(with: tab, beside: sourcePane?.id ?? focusedPaneID, edge: .trailing)
        case .newTab:
            let sourceIndex = sourcePane?.tabs.firstIndex { $0.id == sourceID }
            insertTab(tab, in: sourcePane?.id, at: sourceIndex.map { $0 + 1 } ?? afterShownTab)
        }
        navigateComposer(to: id, tab: tab)
        tab.store.noteFocused()
    }

    func makeTab(opening address: ConversationAddress?, resolved: Conversation? = nil) -> ConversationTab {
        if address == nil, let (device, choice, workspace) = inheritedExecution() {
            let store = ConversationStore(device: device)
            store.windowExecutionChoice = choice
            let tab = ConversationTab(store: store, start: .observeOnly)
            if store.createConversation(runtimeID: choice.runtimeID, cwd: choice.temporary ? nil : workspace?.cwd,
                                        project: choice.temporary ? nil : workspace?.native,
                                        selection: choice.project, temporary: choice.temporary) { return tab }
        }
        let store = ConversationStore(device: address?.device ?? application)
        let conversationID = address?.conversationID
        if let resolved, resolved.id == conversationID { store.rememberOffListConversation(resolved) }
        return ConversationTab(store: store, start: conversationID.map(ConversationStore.Start.open) ?? .draft)
    }

    func bringWindowToFront() {
        onBringWindowToFront?()
        guard let window, NSApp.activationPolicy() != .prohibited else { return }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
    }

    @discardableResult
    private func selectAcrossWindows(showing address: ConversationAddress) -> Bool {
        if select(showing: address) { return true }
        for owner in Self.liveWindows where owner !== self && !owner.closed {
            guard owner.select(showing: address) else { continue }
            owner.bringWindowToFront()
            return true
        }
        return false
    }

    func select(showing address: ConversationAddress) -> Bool {
        guard let (_, tab) = tab(showing: address) else { return false }
        selectTab(tab.id)
        return true
    }

    func tab(showing address: ConversationAddress) -> (Pane, ConversationTab)? {
        for pane in orderedPanes {
            if let tab = pane.tabs.compactMap({ $0 as? ConversationTab }).first(where: { $0.store.isShowing(address) }) {
                return (pane, tab)
            }
        }
        return nil
    }

    func pane(holding tab: UUID) -> Pane? {
        panes.values.first { $0.tabs.contains { $0.id == tab } }
    }
}
