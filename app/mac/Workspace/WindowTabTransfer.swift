import AppKit
import OSLog
import Combine
import VeluneBindings

extension ConversationWindowModel {
    func acceptsDrop(_ link: URL, from row: ListDragSource.Row?, on target: UUID, zone: PaneDropZone = .center) -> Bool {
        guard let group = workspace.groups[target] else { return false }
        let conversationID = ConversationLink.conversation(in: link)?.conversationID
        if let row, conversationID != row.conversationID || !canShow(row.device) { return false }
        let draggedTab = TabDragSource.shared.tab(dropping: link)
        if let draggedTab {
            guard let source = Self.owning(tab: draggedTab), source === self || source.canMoveTab(draggedTab, to: self) else { return false }
        } else if conversationID == nil { return false }
        if case .edge = zone, group.tabs.count == 1 {
            let existing = draggedTab ?? conversationID.flatMap { tab(showing: row?.address ?? resolveLink($0))?.1.id }
            if existing == group.tabs.first { return false }
        }
        return true
    }

    func drop(_ link: URL, on target: UUID, zone: PaneDropZone, at index: Int? = nil, from row: ListDragSource.Row? = nil) {
        guard workspace.groups[target] != nil else { return }
        ListDragSource.shared.accepted()
        let conversationID = ConversationLink.conversation(in: link)?.conversationID
        let rowOwner = row?.device
        if let row {
            guard conversationID == row.conversationID else { return }
            if kind == .single && rowOwner !== application {
                list.presentOperationNotice(L10n.text("标签页只能移到查看同一设备的窗口。"), source: L10n.text("移动标签页"))
                return
            }
        }
        let draggedTab = TabDragSource.shared.tab(dropping: link)
        let address = row?.address ?? conversationID.map(resolveLink)
        let tabID = draggedTab ?? address.flatMap { tab(showing: $0)?.1.id }
        guard let tabID, let source = Self.owning(tab: tabID) else {
            guard draggedTab == nil, let address else { return }
            let tab = makeTab(opening: address)
            switch zone {
            case .center: insertTab(tab, in: target, at: index); noteSelected(tab)
            case .edge(let edge): addPane(with: tab, beside: target, edge: edge)
            }
            return
        }
        guard source === self || source.canMoveTab(tabID, to: self) else {
            list.presentOperationNotice(L10n.text("标签页只能移到查看同一设备的窗口。"), source: L10n.text("移动标签页"))
            return
        }
        let sourceGroup = source === self ? workspace.group(holding: tabID) : nil
        switch zone {
        case .center where sourceGroup == target:
            let before = focusedPaneID
            show(tabID) { $0.move(tabID, to: target, at: index) }
            noteFocus(from: before)
        case .edge where sourceGroup == target && workspace.groups[target]!.tabs.count == 1:
            break
        default:
            guard let tab = takeEditor(tabID, from: source) else { return }
            switch zone {
            case .center:
                guard workspace.groups[target] != nil else { return insertTab(tab) }
                insertTab(tab, in: target, at: index); noteSelected(tab)
            case .edge(let edge):
                guard workspace.groups[target] != nil else { return }
                addPane(with: tab, beside: target, edge: edge)
            }
        }
    }

    func canMoveConversation(to target: ConversationWindowModel, device: DeviceStore) -> Bool {
        target !== self && !closed && !target.closed && target.canShow(device)
    }

    func canMoveTab(_ id: UUID, to target: ConversationWindowModel) -> Bool {
        guard let tab = editors[id] ?? artifactSheet, tab.id == id else { return false }
        return canMoveConversation(to: target, device: (tab as? ConversationTab)?.store.device ?? application)
    }

    func moveConversation(_ address: ConversationAddress, to target: ConversationWindowModel) -> Bool {
        guard canMoveConversation(to: target, device: address.device) else { return false }
        if let (_, tab) = tab(showing: address) { return moveTab(tab.id, to: target) }
        target.openInNewTab(address)
        return true
    }

    func moveTab(_ id: UUID, to target: ConversationWindowModel) -> Bool {
        guard canMoveTab(id, to: target), let tab = target.takeEditor(id, from: self) else { return false }
        target.insertTab(tab)
        target.noteSelected(tab)
        return true
    }

    private func takeEditor(_ id: UUID, from source: ConversationWindowModel) -> EditorTab? {
        guard let tab = source.detach(id, emptying: .leave) else { return nil }
        if source !== self { source.releaseComposerForHandoff(tab) }
        adopt(tab)
        return tab
    }

    func moveTab(_ id: UUID, toPlace place: Int) {
        guard workspace.contains(tab: id) else { return }
        let before = focusedPaneID
        show(id) { $0.moveTab(id, toPlace: place) }
        noteFocus(from: before)
    }

    func splitTab(_ id: UUID, edge: PaneEdge) {
        guard let pane = pane(holding: id), pane.tabs.count > 1, let tab = detach(id, emptying: .keep) else { return }
        addPane(with: tab, beside: pane.id, edge: edge)
    }

    func moveToNewWindow(_ id: UUID, at point: NSPoint? = nil) {
        if artifactSheet?.id == id { return moveArtifactSheetToWindow(at: point) }
        guard canMoveTabToNewWindow, openWorkspaceWindow != nil, let pane = pane(holding: id) else { return }
        let frame = newWindowFrame(size: view(of: pane.id)?.bounds.size, at: point)
        guard let tab = detach(id, emptying: .leave) else { return }
        hand(tab, toNewWindowIn: frame)
    }

    func hand(_ tab: EditorTab, toNewWindowIn frame: NSRect?) {
        guard let openWorkspaceWindow else { return }
        releaseComposerForHandoff(tab)
        Self.registry.transfer(tab)
        let peer: String?
        if let tab = tab as? ConversationTab { peer = tab.store.device.peerID }
        else { peer = device }
        openWorkspaceWindow(.single, WindowSeed(tab: tab.id, device: peer), frame)
    }

    func openInNewWindow(_ address: ConversationAddress, at point: NSPoint? = nil) {
        if let (_, tab) = tab(showing: address) { return moveToNewWindow(tab.id, at: point) }
        guard let openWorkspaceWindow else { return }
        let frame = newWindowFrame(size: nil, at: point)
        openWorkspaceWindow(.single, WindowSeed(conversationID: address.conversationID, device: address.device.peerID), frame)
    }

    func newWindowFrame(size: CGSize?, at point: NSPoint?) -> NSRect? {
        guard let window else { return nil }
        let chrome = window.frame.height - window.contentLayoutRect.height
        let fullScreen = window.styleMask.contains(.fullScreen)
        let requestedWidth = size?.width ?? 720
        let requestedHeight = (size?.height ?? window.contentLayoutRect.height) + chrome
        let minimum = WorkspaceWindows.minimumContentSize
        let width = max(fullScreen ? min(requestedWidth, 720) : requestedWidth, minimum.width)
        let height = max(fullScreen ? min(requestedHeight, 760) : requestedHeight, minimum.height)
        let topLeft = point ?? NSPoint(x: window.frame.minX + 28, y: window.frame.maxY - 28)
        let frame = NSRect(x: topLeft.x, y: topLeft.y - height, width: width, height: height)
        let screen = NSScreen.screens.first { $0.frame.contains(topLeft) } ?? window.screen
        return screen.map { frame.fitted(in: $0.visibleFrame) } ?? frame
    }
}
