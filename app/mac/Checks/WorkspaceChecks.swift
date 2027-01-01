#if VELUNE_DEV_CHECKS
import AppKit

@MainActor func checkWorkspaceWindowLifecycle(home: URL) {
    let manager = WorkspaceWindows.shared
    precondition(manager.controllers.isEmpty)
    let directory = home.appendingPathComponent("restoration-core", isDirectory: true)
    let transport = Transport(stateDirectory: directory, resourcesDirectory: Bundle.main.resourceURL!)
    let application = DeviceStore(transport: transport)
    MacNativePersistenceGate.open()
    defer { MacNativePersistenceGate.close(); try! transport.close(mode: .stoppingWork) }
    let hub = DeviceHub(local: transport)
    hub.localStore = application
    let context = WorkspaceWindows.Context(store: application, previewEmpty: false, previewSettings: false)
    manager.start(context)

    let fresh = WorkspaceWindowController(kind: .single, launch: .open(WindowSeed()), application: application,
                                          previewEmpty: false)
    let newWindow = fresh.window!
    precondition(newWindow.collectionBehavior.isEmpty && !newWindow.styleMask.contains(.fullScreen)
                 && !newWindow.isVisible,
                 "新建窗口应使用 AppKit 默认的空间和全屏行为")
    newWindow.close()

    func restore(_ bytes: Data) -> (NSWindow?, Error?) {
        let archive = try! NSKeyedUnarchiver(forReadingFrom: bytes)
        defer { archive.finishDecoding() }
        var calls = 0
        var result: (NSWindow?, Error?) = (nil, nil)
        WorkspaceWindowRestoration.restoreWindow(withIdentifier: .init("restored-window"), state: archive) { window, error in
            calls += 1
            result = (window, error)
        }
        precondition(calls == 1)
        return result
    }
    var restoredLayouts = true
    for (kind, device): (ConversationWindowKind, String?) in [(.workspace, nil), (.single, "fork-peer")] {
        let id = UUID().uuidString
        let owner = device.map { hub.store(for: $0) } ?? application
        let saved = ConversationWindowModel(application: owner, kind: kind).savedLayout
        application.windowWorkspaceJournal.save(saved, id: id)
        application.windowWorkspaceJournal.flush()
        let journal = application.windowWorkspaceJournal.restore(.exact(id), kind: kind, device: device)
        let original = manager.restore(kind, id: id, device: device)!
        let controller = manager.controllers.first { $0.window === original }!
        precondition(original.isRestorable && original.restorationClass === WorkspaceWindowRestoration.self
                     && original.delegate === controller, "AppKit must register this window's state writer and restorer")
        let archive = NSKeyedArchiver(requiringSecureCoding: true)
        original.delegate?.window?(original, willEncodeRestorableState: archive)
        archive.finishEncoding()
        controller.model.persistWorkspace()
        controller.model.noteWindowClosed()
        manager.closed(controller)
        original.delegate = nil
        original.close()
        precondition(manager.controllers.isEmpty)
        let (restored, error) = restore(archive.encodedData)
        guard let restored, let reopened = manager.controllers.first(where: { $0.window === restored }) else {
            preconditionFailure("窗口恢复回执缺失：\(String(describing: error))")
        }
        precondition(error == nil && restored !== original && reopened.id == id && reopened.kind == kind && reopened.device == device
                     && reopened.model.application === owner
                     && restored.identifier?.rawValue == "velune.window.\(id)" && !restored.isVisible)
        precondition(restored.collectionBehavior.contains(.fullScreenPrimary)
                     && restored.collectionBehavior.isDisjoint(with: [.fullScreenNone, .fullScreenDisallowsTiling]),
                     "AppKit 恢复的窗口立即支持恢复全屏")
        restored.contentView?.layoutSubtreeIfNeeded()
        let deadline = Date().addingTimeInterval(3)
        while !reopened.model.acceptsWorkspacePersistence, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        if !reopened.model.acceptsWorkspacePersistence || reopened.model.focusedPaneID != saved.focused
            || reopened.model.savedLayout.panes != saved.panes {
            restoredLayouts = false
            let state = "kind=\(kind.rawValue) journal=\(journal?.focused.uuidString ?? "missing") expected=\(saved.focused) actual=\(reopened.model.focusedPaneID) ready=\(reopened.model.acceptsWorkspacePersistence)"
            FileHandle.standardError.write(Data("FAIL hidden restored window \(state)\n".utf8))
            for problem in application.problems + owner.problems {
                FileHandle.standardError.write(Data("\(problem.localizedDetail)\n".utf8))
            }
        }
        let (same, secondError) = restore(archive.encodedData)
        precondition(same === restored && secondError == nil && manager.controllers.count == 1)
        restored.close()
        precondition(owner.windowWorkspaceJournal.restore(.exact(id), kind: kind, device: device) == nil)
    }

    let first = manager.open(.workspace)!, second = manager.open(.workspace)!
    first.model.aggregated.setArchived(true)
    first.model.tools.move(.outline, to: .docked(.right))
    first.model.tools.rightWidth = 365
    first.model.tools.collapse(.right)
    first.model.tools.outlinePresentation = .inPlace
    second.model.tools.move(.agents, to: .docked(.left))
    let left = first.model.tools, right = second.model.tools
    ConversationWindowModel.setOutlineForm(.listed, application: application)
    let new = manager.open(.workspace)!
    precondition(first.model.tools == left && second.model.tools == right && new.model.tools[.outline].place == .docked(.right))
    precondition(new.model.aggregated.archived && !second.model.aggregated.archived)
    first.model.saveWindow(named: "Synthetic A", asCopy: false)
    let original = first.model.namedWindow!.id
    precondition(manager.openNamed(original) === first)
    first.model.saveWindow(named: "Synthetic B", asCopy: true)
    let copy = first.model.namedWindow!.id
    precondition(original != copy)
    first.model.aggregated.setArchived(false)
    first.model.tools.rightWidth = 320
    first.window!.close()
    let savedOriginal = manager.openNamed(original)!, savedCopy = manager.openNamed(copy)!
    precondition(savedOriginal.model.tools == left && savedCopy.model.tools.rightWidth == 320)
    precondition(savedOriginal.model.aggregated.archived && !savedCopy.model.aggregated.archived,
                 "Named windows restore their own list scope")
    precondition(Set(savedOriginal.model.allTabs.map(\.id)).isDisjoint(with: Set(savedCopy.model.allTabs.map(\.id))))
    savedCopy.model.saveWindow(named: "Synthetic C", asCopy: false)
    precondition(savedCopy.model.namedWindow?.id == copy && manager.namedWindows.contains { $0.name == "Synthetic C" })
    manager.deleteNamed(copy)
    precondition(savedCopy.model.namedWindow == nil && manager.openNamed(copy) == nil)
    manager.deleteNamed(original)
    for controller in [second, new, savedOriginal, savedCopy] { controller.window?.close() }
    let reviewPassed = checkWindowReviewRegressions(manager: manager, application: application, home: home)
    for (id, kind) in [("broken-uuid", "conversation"), (UUID().uuidString, "broken-kind")] {
        let archive = NSKeyedArchiver(requiringSecureCoding: true)
        archive.encode(id as NSString, forKey: "veluneWindowID")
        archive.encode(kind as NSString, forKey: "veluneWindowKind")
        archive.finishEncoding()
        let (window, error) = restore(archive.encodedData)
        let failure = error as NSError?
        precondition(window == nil && failure?.domain == NSCocoaErrorDomain && failure?.code == CocoaError.coderReadCorrupt.rawValue
                     && manager.controllers.isEmpty, "损坏的恢复标识或类型必须拒绝，不能创建窗口")
    }
    precondition(restoredLayouts && reviewPassed, "窗口恢复或审查回归失败，见逐项断言")
    checkToolbarClickKeepsFocus()
    checkQuitKeepsWindows(manager: manager, home: home)
}

/// Panes extend under the title bar. Pressing a toolbar button must not focus the group that happens to lie beneath it,
/// or the tool it opens describes the wrong conversation.
@MainActor private func checkToolbarClickKeepsFocus() {
    let model = ConversationWindowModel(application: DeviceStore.preview(), kind: .workspace)
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 760),
                          styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    let shell = WorkspaceShell(window: window, model: model, previewEmpty: false)
    model.start(.open(WindowSeed()))
    let left = model.focusedPaneID
    model.split(.horizontal)
    let right = model.focusedPaneID
    window.setContentSize(NSSize(width: 1200, height: 760))
    for _ in 0..<5 { window.layoutIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
    let rightView = model.view(of: right)!
    func press(_ point: NSPoint) {
        model.focus(left)
        _ = model.handleMouseDown(NSEvent.mouseEvent(with: .leftMouseDown, location: point, modifierFlags: [], timestamp: 0,
                                                     windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!)
    }
    let buttons = window.toolbar!.items.compactMap(\.view).filter { $0 is ToolbarButtonView && $0.window === window && !$0.isHiddenOrHasHiddenAncestor }
    var overRight = 0
    for button in buttons {
        let point = button.convert(NSPoint(x: button.bounds.midX, y: button.bounds.midY), to: nil)
        if window.contentView!.hitTest(window.contentView!.superview!.convert(point, from: nil))?.isDescendant(of: rightView) == true { overRight += 1 }
        press(point)
        precondition(model.focusedPaneID == left, "点击工具栏按钮改变了聚焦的分组 \(button.accessibilityLabel() ?? "")")
    }
    precondition(overRight > 0, "测试前提：至少一个工具栏按钮压在右侧分组上方，共 \(buttons.count) 个按钮")
    press(rightView.convert(NSPoint(x: rightView.bounds.midX, y: rightView.bounds.midY), to: nil))
    precondition(model.focusedPaneID == right, "点击分组内容仍应聚焦该分组")
    model.noteWindowClosed()
    withExtendedLifetime(shell) { window.close() }
    FileHandle.standardError.write(Data("PASS toolbar clicks keep the focused group; clicks in a group focus it\n".utf8))
}

/// Once termination is allowed, AppKit closes every window. That close must not count as the user closing the window.
@MainActor private func checkQuitKeepsWindows(manager: WorkspaceWindows, home: URL) {
    let directory = home.appendingPathComponent("quit-windows", isDirectory: true)
    var hub: DeviceHub?
    func launch() -> DeviceStore {
        let transport = Transport(stateDirectory: directory, resourcesDirectory: Bundle.main.resourceURL!)
        try! transport.prepareForLaunch()
        let store = DeviceStore(transport: transport)
        hub = DeviceHub(local: transport)
        hub!.localStore = store
        manager.start(.init(store: store, previewEmpty: false, previewSettings: false))
        return store
    }
    func quit(_ store: DeviceStore) {
        for controller in manager.controllers { controller.model.persistWorkspace() }
        var receipt: Result<ShutdownReceipt, Error>?
        store.shutdown(mode: .stoppingWork) { receipt = $0 }
        let deadline = Date().addingTimeInterval(15)
        while receipt == nil, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        guard case .success = receipt else { preconditionFailure("退出未完成：\(String(describing: receipt))") }
        NotificationCenter.default.post(name: NSApplication.willTerminateNotification, object: NSApp)
        for controller in manager.controllers { controller.window?.close() }
        precondition(manager.controllers.isEmpty)
    }

    let store = launch()
    let windows = (0..<3).map { _ in manager.open(.workspace)! }
    for (index, controller) in windows.enumerated() {
        for _ in 0..<index { controller.model.split(.horizontal) }
        controller.model.openInNewTab()
    }
    let paired = manager.open(.single, seed: WindowSeed(device: "quit-peer"))!
    let pairedID = paired.id, pairedPanes = paired.model.savedLayout.panes
    let expected = windows.map { (id: $0.id, layout: $0.model.savedLayout) }
    precondition(expected.map(\.layout.panes.count) == [1, 2, 3])
    quit(store)

    let reopened = launch()
    for (id, layout) in expected {
        precondition(reopened.windowWorkspaceJournal.restore(.exact(id)) != nil, "退出 Velune 删除了仍打开的窗口的恢复记录")
        _ = manager.restore(.workspace, id: id, device: nil)
        let restored = manager.controllers.first { $0.id == id }!.model.savedLayout
        precondition(restored.layout == layout.layout && restored.panes == layout.panes && restored.conversations == layout.conversations,
                     "重新打开后，每个窗口的分组、标签与会话应和退出前一致")
    }
    _ = manager.restore(.single, id: pairedID, device: "quit-peer")
    precondition(manager.controllers.first { $0.id == pairedID }?.model.savedLayout.panes == pairedPanes, "已配对设备的窗口也应原样恢复")
    manager.controllers.first { $0.id == expected[0].id }!.window!.close()
    precondition(reopened.windowWorkspaceJournal.restore(.exact(expected[0].id)) == nil, "用户关闭的窗口不应在下次启动时恢复")
    quit(reopened)
    FileHandle.standardError.write(Data("PASS quit keeps every open window's groups, tabs and conversations; a window the user closed stays closed\n".utf8))
}
import Combine
import VeluneBindings

extension ConversationTab {
    func checkSendQueue(step: Int = 0, attempts: Int = 0) {
        guard attempts < 120 else {
            FileHandle.standardError.write(Data("FAIL send-queue: step \(step) did not reach its required sending state\n".utf8))
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [self] in
            let texts = ["第一条排队消息", "第二条排队消息：比较长的一段文字，用来看两行截断在窄面板里是否得体，以及悬停时删除按钮的位置。", "第三条"]
            let ready = step == 0 ? store.canSend : store.canQueue
            guard ready, store.submit(.init(text: step == 0 ? "TURN_HOLD" : texts[step - 1]), via: step == 0 ? .send() : .queue) == .started else {
                return checkSendQueue(step: step, attempts: attempts + 1)
            }
            if step < texts.count { checkSendQueue(step: step + 1) }
        }
    }

    func checkEditMessage(attempts: Int = 0) {
        guard attempts < 120 else {
            FileHandle.standardError.write(Data("FAIL edit-message: no editable second user message appeared\n".utf8))
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [self] in
            let users = transcript(of: store).filter { $0.role == .user }
            guard users.count > 1, store.editability(of: users[1].id) != nil else { return checkEditMessage(attempts: attempts + 1) }
            edit(messageID: users[1].id)
        }
    }
    private func transcript(of store: ConversationStore) -> [DeliveredMessage] { store.transcript.rows.map(\.message) }
}

extension ConversationWindowModel {
    func checkListActions(step: Int = 0, attempts: Int = 0) {
        guard attempts < 240 else { return Self.checkLog("FAIL list-actions: step \(step) timed out") }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [self] in
            let next = { (step: Int) in self.checkListActions(step: step) }
            let retry = { self.checkListActions(step: step, attempts: attempts + 1) }
            guard let id = application.conversations.first(where: { tab(showing: application.address(of: $0.id)) == nil })?.id ?? application.conversations.first?.id else { return retry() }
            switch step {
            case 0:
                openComposerSheet(application.address(of: id))
                Self.checkLog("CHECK list-actions: sheet opened"); next(1)
            case 1:
                guard let tab = composerSheetTab, tab.store.canSend, tab.store.nextTurnSettled else { return retry() }
                tab.composer.fillIfEmpty("SHEET_MESSAGE HOLD", attachments: [])
                DispatchQueue.main.asyncAfter(deadline: .now() + 4) { ComposerContext(tab: tab, model: tab.composer).send(); next(2) }
            case 2:
                guard composerSheetTab == nil else { return retry() }
                Self.checkLog("CHECK list-actions: sheet closed after the send was accepted"); next(3)
            case 3:
                guard let activity = application.observedStop(id) else { return retry() }
                application.stopObserved([activity])
                Self.checkLog("CHECK list-actions: stop requested from the list"); next(4)
            case 4:
                guard application.resumableConversations[id] != nil, !application.isConversationRunning(id) else { return retry() }
                resumeFromList(application.address(of: id))
                Self.checkLog("CHECK list-actions: continue requested from the list"); next(5)
            case 5:
                guard !hasBackgroundResumeForCheck, application.resumableConversations[id] == nil else { return retry() }
                Self.checkLog("CHECK list-actions: done")
            default: break
            }
        }
    }

    func checkSideChat(step: Int = 0, attempts: Int = 0, expected: ConversationTab? = nil, original: ConversationTab? = nil) {
        guard attempts < 180 else { return Self.checkLog("CHECK side-chat: step \(step) timed out") }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [self] in
            let next = { (step: Int, chat: ConversationTab?, source: ConversationTab?) in
                self.checkSideChat(step: step, expected: chat, original: source)
            }
            let retry = { self.checkSideChat(step: step, attempts: attempts + 1, expected: expected, original: original) }
            guard let id = application.conversations.first?.id else { return retry() }
            switch step {
            case 0:
                sideChatPresentation = .split
                openInNewTab()
                let source = focused
                openSideChat(on: application.address(of: id))
                next(1, nil, source)
            case 1:
                guard let chat = sheetTab, chat.store.canSend, !chat.store.isLoading else { return retry() }
                guard focused === original, application.focusedConversation === original?.store,
                      conversationTabs.allSatisfy({ $0 === chat || !$0.store.isSideChat }), original?.store.loadedConversationID != id else {
                    return Self.checkLog("CHECK side-chat: list action changed the current editor")
                }
                let sideID = chat.store.loadedConversationID
                chat.store.createConversation()
                guard chat.store.loadedConversationID == sideID else { return Self.checkLog("CHECK side-chat: new conversation replaced the side session") }
                chat.composer.fillIfEmpty("SIDE_QUESTION_FROM_APP", attachments: [])
                ComposerContext(tab: chat, model: chat.composer).send()
                Self.checkLog("CHECK side-chat: list opened sheet without changing editor; shared send")
                next(2, chat, original)
            case 2:
                guard let chat = expected, chat.store.canSend, !chat.store.isLoading,
                      chat.store.transcript.rows.contains(where: { $0.message.role == .assistant }) else { return retry() }
                focusConversation(chat)
                perform(.find)
                guard commandTab === chat, chat.find.isShown, original?.find.isShown == false else {
                    return Self.checkLog("CHECK side-chat: find targeted another editor")
                }
                chat.find.query = "SIDE_REPLY"
                chat.composer.fillIfEmpty("A FOLLOW-UP STILL BEING TYPED", attachments: [])
                Self.checkLog("CHECK side-chat: sheet answered; shared find")
                DispatchQueue.main.asyncAfter(deadline: .now() + 10) { next(3, chat, original) }
            case 3:
                guard let chat = expected else { return }
                presentSideChat(chat, as: .split)
                guard sheetTab == nil, pane(holding: chat.id) != nil,
                      pane(holding: chat.id)?.id != pane(holding: original!.id)?.id,
                      chat.composer.submission == "A FOLLOW-UP STILL BEING TYPED",
                      savedLayout.isWhole, savedLayout.panes.values.allSatisfy({ !$0.tabs.contains(chat.id) }) else {
                    return Self.checkLog("CHECK side-chat: editor split or restoration is wrong")
                }
                Self.checkLog("CHECK side-chat: peer editor split; draft and reading retained; restoration excludes side")
                DispatchQueue.main.asyncAfter(deadline: .now() + 10) { next(4, chat, original) }
            case 4:
                guard let chat = expected else { return }
                guard !(chat.composer.isFocused && original?.composer.isFocused == true) else {
                    return Self.checkLog("CHECK side-chat: stale composer focus after moving editor: side=\(chat.composer.isFocused), source=\(original?.composer.isFocused ?? false)")
                }
                sideChatPresentation = .sheet
                guard sheetTab === chat, pane(holding: chat.id) == nil, focused === original,
                      chat.composer.submission == "A FOLLOW-UP STILL BEING TYPED", chat.find.query == "SIDE_REPLY" else {
                    return Self.checkLog("CHECK side-chat: sheet move lost state")
                }
                chat.find.isShown = false
                ComposerContext(tab: chat, model: chat.composer).send()
                next(5, chat, original)
            case 5:
                guard let chat = expected, chat.store.canSend, chat.store.acceptedSubmissions == 2 else { return retry() }
                chat.composer.fillIfEmpty("SIDE_Q_HOLD", attachments: [])
                ComposerContext(tab: chat, model: chat.composer).send()
                next(6, chat, original)
            case 6:
                guard let chat = expected, chat.store.canCancel, !chat.store.isLoading else { return retry() }
                focusConversation(chat)
                guard canPerform(.stop), !canPerform(.attach), !canPerform(.chooseModel) else {
                    return Self.checkLog("CHECK side-chat: wrong command capabilities")
                }
                perform(.stop)
                next(7, chat, original)
            case 7:
                guard let chat = expected, chat.store.canSend else { return retry() }
                chat.composer.fillIfEmpty("SIDE_Q_AFTER_STOP", attachments: [])
                ComposerContext(tab: chat, model: chat.composer).send()
                next(8, chat, original)
            case 8:
                guard let chat = expected, chat.store.canSend, chat.store.acceptedSubmissions == 4 else { return retry() }
                chat.composer.fillIfEmpty("SIDE_Q_CLOSE HOLD", attachments: [])
                ComposerContext(tab: chat, model: chat.composer).send()
                next(9, chat, original)
            case 9:
                guard let chat = expected, chat.store.canCancel, !chat.store.isLoading else { return retry() }
                perform(.closeTab)
                guard commandTab === original, !conversationTabs.contains(where: { $0 === chat }) else {
                    return Self.checkLog("CHECK side-chat: close kept command target")
                }
                original?.store.openLinkedConversation(id: id)
                next(10, nil, original)
            case 10:
                guard let source = original, source.store.sideChatTarget != nil else { return retry() }
                sideChatPresentation = .split
                openSideChat(from: source)
                next(11, focused, original)
            case 11:
                guard let chat = expected, let reopened = chat.store.loadedConversationID,
                      reopened == application.sideChats[id]?.sideChatId, chat.store.canCancel || chat.store.canSend else { return retry() }
                guard chat.store.isSideChat, chat.sideChatParentID == original?.id else {
                    return Self.checkLog("CHECK side-chat: menu did not open a peer editor")
                }
                original?.store.createConversation()
                next(12, chat, original)
            case 12:
                guard let chat = expected, !conversationTabs.contains(where: { $0 === chat }) else { return retry() }
                guard savedLayout.isWhole else { return Self.checkLog("CHECK side-chat: invalid saved layout") }
                Self.checkLog("CHECK side-chat: shared stop and follow-up; closed while answering; source lifecycle; done")
            default: break
            }
        }
    }

    private static func checkLog(_ line: String) { FileHandle.standardError.write(Data((line + "\n").utf8)) }
}
#endif
