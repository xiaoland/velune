#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor private final class ListKeyboardFixturePanel: NSPanel {
    override var canBecomeKey: Bool { false }
}

@MainActor private struct ListKeyboardFixture {
    let device = DeviceStore.preview()
    let model: ConversationWindowModel
    let host: NSWindow
    let shell: WorkspaceShell
    let table: SessionListTableView
    var list: SessionListViewController { table.controller! }

    init() {
        let rows = ["keyboard-current", "keyboard-next", "keyboard-last"].enumerated().map { index, id in
            var row = listCheckRow(id, group: .all, unread: id == "keyboard-next")
            row.conversation.updatedAtUnixMs = Int64(3_000 - index)
            row.conversation.createdAtUnixMs = Int64(3_000 - index)
            if id != "keyboard-last" { row.project = nil }
            return row
        }
        seedList(device, rows, groups: [.all], grouping: .none)
        model = ConversationWindowModel(application: device, kind: .workspace)
        model.start(.open(WindowSeed(conversationID: "keyboard-current")))
        let size = NSSize(width: 1100, height: 720)
        let panel = ListKeyboardFixturePanel(contentRect: NSRect(origin: .zero, size: size),
                            styleMask: [.titled, .resizable, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.hidesOnDeactivate = false
        host = panel
        host.title = "Velune · 键盘验收"
        host.isReleasedWhenClosed = false
        host.isRestorable = false
        host.appearance = NSAppearance(named: CommandLine.arguments.contains("--editor-check-dark") ? .darkAqua : .aqua)
        shell = WorkspaceShell(window: host, model: model, previewEmpty: false)
        host.setContentSize(size)
        shell.split.view.layoutSubtreeIfNeeded()
        table = listCheckSubview(SessionListTableView.self, in: shell.split.sidebarItem.viewController.view)!
        table.controller!.refresh()
        precondition(host.makeFirstResponder(table))
    }

    func index(_ id: String) -> Int {
        list.snapshot.items.firstIndex { $0.id.selection?.conversation == id }!
    }

    func chooseNext() {
        let current = table.selectedRow
        precondition(current == index("keyboard-current"))
        let next = index("keyboard-next")
        let code: UInt16 = next > current ? 125 : 126
        let symbol = next > current ? NSDownArrowFunctionKey : NSUpArrowFunctionKey
        precondition(abs(next - current) == 1, "夹具须包含相邻行")
        table.keyDown(with: listCheckKey(host, code: code, text: String(UnicodeScalar(symbol)!), flags: .function))
        precondition(table.selectedRow == next, "方向键须移动原生列表选中")
    }

    func space() {
        host.firstResponder?.keyDown(with: listCheckKey(host, code: 49, text: " "))
    }
}

@MainActor private func listCheckSubview<T: NSView>(_ type: T.Type, in view: NSView) -> T? {
    (view as? T) ?? view.subviews.lazy.compactMap { listCheckSubview(type, in: $0) }.first
}

@MainActor func listPreviewMenu(in table: SessionListTableView, row: Int) -> (NSMenu, Int)? {
    let rect = table.rect(ofRow: row)
    let location = table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
    let event = NSEvent.mouseEvent(with: .rightMouseDown, location: location, modifierFlags: [], timestamp: 0,
                                   windowNumber: table.window?.windowNumber ?? 0, context: nil, eventNumber: 1,
                                   clickCount: 1, pressure: 1)!
    guard let submenu = table.menu(for: event)?.item(withTitle: "打开方式")?.submenu else { return nil }
    let index = submenu.indexOfItem(withTitle: "在弹窗中打开")
    guard index >= 0 else { return nil }
    let command = submenu.items[index]
    precondition(command.keyEquivalent.isEmpty && command.badge?.stringValue == "␣")
    return (submenu, index)
}

@MainActor func checkListKeyboardPreview() {
    let fixture = ListKeyboardFixture()
    let (model, list, table, host) = (fixture.model, fixture.list, fixture.table, fixture.host)
    defer { host.close(); model.noteWindowClosed() }
    let layout = model.workspace
    let tabs = model.allTabs.map(\.id)
    fixture.chooseNext()
    precondition(model.focused.store.selectedConversationID == "keyboard-current" && model.sheetTab == nil,
                 "方向键只移动选中，不能在编辑区或弹窗打开会话")
    precondition(fixture.device.conversations.first { $0.id == "keyboard-next" }?.unread == true)
    model.noteTabsChanged()
    list.refresh()
    runListLoop()
    precondition(list.selectedRows.map(\.conversation) == ["keyboard-next"], "刷新不能把列表选中拉回编辑区")
    let selectable = list.snapshot.items.indices.filter { list.snapshot.items[$0].id.selection != nil }
    for (code, scalar, expected) in [(UInt16(115), NSHomeFunctionKey, selectable.first!),
                                      (121, NSPageDownFunctionKey, selectable.last!),
                                      (116, NSPageUpFunctionKey, selectable.first!),
                                      (119, NSEndFunctionKey, selectable.last!)] {
        table.keyDown(with: listCheckKey(host, code: code, text: String(UnicodeScalar(scalar)!), flags: .function))
        precondition(table.selectedRow == expected && model.focused.store.selectedConversationID == "keyboard-current"
                     && model.sheetTab == nil, "Home、End 和 Page 键只能移动列表选择")
    }

    let next = fixture.index("keyboard-next")
    table.selectRowIndexes(IndexSet([next, fixture.index("keyboard-last")]), byExtendingSelection: false)
    fixture.space()
    precondition(model.sheetTab == nil && listPreviewMenu(in: table, row: next) == nil,
                 "多选时不能从空格或菜单打开弹窗")
    table.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
    fixture.space()
    precondition(model.sheetTab?.store.selectedConversationID == "keyboard-next")
    precondition(model.workspace == layout && model.allTabs.map(\.id) == tabs)
    let readingPanel = ConversationPreviewPanel(contentRect: .zero, styleMask: .titled, backing: .buffered, defer: true)
    readingPanel.contentViewController = ConversationSheetController(window: model, tab: model.sheetTab!)
    readingPanel.sendEvent(listCheckKey(readingPanel, code: 53, text: "\u{1b}"))
    precondition(model.sheetTab == nil, "Esc must dismiss even when sent directly to the reading panel")
    readingPanel.close()

    let (menu, index) = listPreviewMenu(in: table, row: next)!
    menu.performActionForItem(at: index)
    precondition(model.isSheetPreview && model.sheetTab?.store.selectedConversationID == "keyboard-next")
    precondition(model.workspace == layout && model.allTabs.map(\.id) == tabs,
                 "原生菜单须打开同一会话弹窗，保留编辑区标签")
    model.closeSheet()

    checkProjectCreationMenus(fixture)
    checkPaletteReadingPreview(fixture)

    let draft = model.composer(for: model.focused)
    draft.restoreSavedDraft(.init(text: "原有草稿", attachments: []))
    table.selectRowIndexes(IndexSet(integer: fixture.index("keyboard-current")), byExtendingSelection: false)
    fixture.space()
    let preview = model.sheetTab!
    precondition(preview !== model.focused && preview.store === model.focused.store)
    precondition(model.composer(for: preview) === draft)
    let panel = ConversationPreviewPanel(contentRect: NSRect(x: 0, y: 0, width: 800, height: 580),
                                        styleMask: .titled, backing: .buffered, defer: true)
    panel.isReleasedWhenClosed = false
    let content = ConversationSheetController(window: model, tab: preview)
    panel.contentViewController = content
    panel.contentView?.layoutSubtreeIfNeeded()
    precondition(panel.makeFirstResponder(content.view) && panel.firstResponder === content.view)
    let input = listCheckSubview(ComposerTextView.self, in: content.view)!
    precondition(panel.makeFirstResponder(input))
    let space = listCheckKey(panel, code: 49, text: " ")
    input.setSelectedRange(NSRange(location: input.string.utf16.count, length: 0))
    panel.sendEvent(space)
    precondition(model.sheetTab === preview && input.string == "原有草稿 ", "输入框中的空格须写入文字")
    precondition(panel.makeFirstResponder(content.view) && panel.firstResponder === content.view)
    panel.sendEvent(space)
    precondition(model.sheetTab == nil && model.allTabs.map(\.id) == tabs)
    precondition(model.composer(for: model.focused) === draft)
    panel.close()

    let search = list.header.focusSearch()!
    search.string = "关键词"
    search.setSelectedRange(NSRange(location: search.string.utf16.count, length: 0))
    fixture.space()
    precondition(search.string == "关键词 " && model.sheetTab == nil)

    precondition(host.makeFirstResponder(table))
    table.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
    let down = String(UnicodeScalar(NSDownArrowFunctionKey)!)
    table.keyDown(with: listCheckKey(host, code: 125, text: down, flags: .command))
    precondition(model.focused.store.selectedConversationID == "keyboard-next" && model.allTabs.map(\.id) == tabs)
    table.selectRowIndexes(IndexSet(integer: fixture.index("keyboard-last")), byExtendingSelection: false)
    table.keyDown(with: listCheckKey(host, code: 125, text: down, flags: [.command, .option]))
    precondition(model.focused.store.selectedConversationID == "keyboard-last" && model.tabCount == tabs.count + 1)
    listCheckNote("PASS list keyboard selection, refresh, native menu dispatch, preview layout, text input, shared draft and scoped open")
}

@MainActor private func checkProjectCreationMenus(_ fixture: ListKeyboardFixture) {
    let name = L10n.text("用此文件夹创建项目…")
    let listMenu = fixture.list.contextMenu(row: fixture.index("keyboard-next"))!
    let tab = TabItemView(tab: fixture.model.focused, bar: nil, model: fixture.model)
    let tabMenu = tab.menu(for: listCheckKey(fixture.host, code: 49, text: " "))!
    for menu in [listMenu, tabMenu] {
        let create = menu.indexOfItem(withTitle: name)
        precondition(create > menu.indexOfItem(withTitle: L10n.text("置顶")) && create >= 0,
                     "Unassigned conversations offer project creation after everyday actions")
    }
    let assigned = fixture.list.contextMenu(row: fixture.index("keyboard-last"))!
    precondition(assigned.item(withTitle: name) == nil, "An assigned conversation cannot create another project")
    let device = fixture.device
    let value = device.conversations.first { $0.id == "keyboard-next" }!
    let seed = ProjectLocationSeed(unassigned: value, on: device)!
    precondition(seed.value == value.cwd, "Project creation uses the selected conversation folder")
}

@MainActor private func checkPaletteReadingPreview(_ fixture: ListKeyboardFixture) {
    let (model, host) = (fixture.model, fixture.host)
    model.showPalette(.conversations)
    let panel = (host.childWindows ?? []).compactMap { $0 as? ChildPanel }.first!
    let root = panel.contentView!
    let input = listCheckSubview(PaletteTextField.self, in: root)!
    let results = listCheckSubview(ToolTable.self, in: root)!
    precondition(panel.makeFirstResponder(input))
    let editor = input.currentEditor() as! NSTextView
    editor.keyDown(with: listCheckKey(panel, code: 49, text: " "))
    precondition(editor.string == " " && model.sheetTab == nil)
    editor.keyDown(with: listCheckKey(panel, code: 51, text: "\u{7f}"))
    editor.keyDown(with: listCheckKey(panel, code: 48, text: "\t"))
    precondition(panel.firstResponder === results, "Tab moves from search into the conversation results")
    results.keyDown(with: listCheckKey(panel, code: 48, text: "\t", flags: .shift))
    let restoredEditor = input.currentEditor() as! NSTextView
    precondition(panel.firstResponder === restoredEditor, "Shift-Tab returns to editing the search query")
    restoredEditor.keyDown(with: listCheckKey(panel, code: 48, text: "\t"))
    results.keyDown(with: listCheckKey(panel, code: 49, text: " "))
    precondition(model.isSheetPreview && model.palette == nil && panel.parent == nil)
    precondition(model.sheetPreviewOrigin?.window === host, "预览应归属工作区父窗")
    model.closeSheet()
    model.showPalette(.conversations)
    let escapePanel = (host.childWindows ?? []).compactMap { $0 as? ChildPanel }.first!
    let escapeResults = listCheckSubview(ToolTable.self, in: escapePanel.contentView!)!
    precondition(escapePanel.makeFirstResponder(escapeResults))
    let escape = listCheckKey(escapePanel, code: 53, text: "\u{1b}")
    precondition(KeyRouter.route(escape) && model.palette == nil && escapePanel.parent == nil,
                 "结果列表中的 Escape 也应关闭命令面板")
}

@MainActor func captureListKeyboardPreview() -> Never {
    let app = NSApplication.shared
    precondition(Bundle.main.object(forInfoDictionaryKey: "LSUIElement") as? Bool == true)
    _ = app.setActivationPolicy(.accessory)
    precondition(!app.isActive)
    let foreground = NSWorkspace.shared.frontmostApplication?.processIdentifier
    MacNativePersistenceGate.close()
    let fixture = ListKeyboardFixture()
    let (host, model, table) = (fixture.host, fixture.model, fixture.table)
    let coordinator = WorkspaceSheetCoordinator(window: host, model: model)
    let folder = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"]!, isDirectory: true)
    func settle(_ label: String, until ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(4)
        repeat {
            host.contentView?.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.04))
            let unchanged = NSWorkspace.shared.frontmostApplication?.processIdentifier == foreground
            let isKey = host.isKeyWindow || host.attachedSheet?.isKeyWindow == true
            precondition(!app.isActive && !isKey && unchanged,
                         "\(label)：截图夹具不可获取桌面焦点 (active=\(app.isActive), key=\(isKey), unchanged=\(unchanged))")
            if ready() { return }
        } while Date() < deadline
        preconditionFailure(label)
    }
    var captureFailed = false
    func capture(_ window: NSWindow, as name: String) {
        precondition(window.isVisible && window.windowNumber > 0)
        listCheckNote("CAPTURE window=\(window.windowNumber) \(name)")
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        process.arguments = ["-x", "-o", "-l", String(window.windowNumber), folder.appendingPathComponent(name + ".png").path]
        do {
            try process.run()
            process.waitUntilExit()
            captureFailed = captureFailed || process.terminationStatus != 0
        } catch {
            listCheckNote("截图失败 \(error)")
            captureFailed = true
        }
    }

    host.orderBack(nil)
    settle("隔离工作区须可见") { host.isVisible }
    fixture.chooseNext()
    settle("选中保留") { table.selectedRow == fixture.index("keyboard-next") }
    capture(host, as: "selection")
    fixture.space()
    settle("空格须挂载原生会话 sheet") { host.attachedSheet is ConversationPreviewPanel && host.attachedSheet?.isVisible == true }
    let panel = host.attachedSheet!
    precondition(panel.firstResponder === panel.contentViewController?.view, "打开预览时焦点须留在阅读面板")
    precondition(host.makeFirstResponder(nil))
    panel.sendEvent(listCheckKey(panel, code: 49, text: " "))
    settle("关闭弹窗须恢复列表焦点及原选中") {
        host.attachedSheet == nil && host.firstResponder === table && table.selectedRow == fixture.index("keyboard-next")
    }

    let layout = model.workspace
    let (menu, index) = listPreviewMenu(in: table, row: fixture.index("keyboard-next"))!
    menu.performActionForItem(at: index)
    settle("菜单须挂载同一类原生会话 sheet") {
        host.attachedSheet is ConversationPreviewPanel && host.attachedSheet?.isVisible == true
            && model.sheetTab?.store.selectedConversationID == "keyboard-next"
    }
    precondition(model.workspace == layout)
    let menuSheet = host.attachedSheet!
    let reading = model.sheetTab!.reading.table
    precondition(reading.selectionOutline.isHidden, "打开预览时不能显示正文焦点框")
    capture(menuSheet, as: "sheet")
    menuSheet.sendEvent(listCheckKey(menuSheet, code: 48, text: "\t"))
    settle("Tab 须进入正文并显示其焦点框") {
        menuSheet.firstResponder === reading.document && !reading.selectionOutline.isHidden
    }
    let selected = reading.selectedIndex!
    let bottom = reading.currentLayout(selected)!.elements.compactMap { element -> CGFloat? in
        guard case .text(_, let frame, _) = element else { return nil }
        return frame.maxY
    }.max()!
    let gap = reading.selectionOutline.frame.maxY - (reading.rowRect(selected).minY + bottom)
    precondition((0...5).contains(gap), "正文焦点框底部须贴合文字，不能包含消息操作区")
    capture(menuSheet, as: "sheet-tab-focus")
    precondition(menuSheet.performKeyEquivalent(with: listCheckKey(menuSheet, code: 53, text: "\u{1b}")))
    settle("Esc 须关闭原生 sheet 并归还焦点") { host.attachedSheet == nil && host.firstResponder === table }

    checkPreviewScroll(fixture, settle: settle)
    listCheckNote("PASS native sheet reading focus, Tab outline, arrow/Page scrolling, Space/Esc dismissal and first responder restoration")
    host.close()
    model.noteWindowClosed()
    withExtendedLifetime(coordinator) {}
    exit(captureFailed ? 1 : 0)
}

@MainActor private func checkPreviewScroll(_ fixture: ListKeyboardFixture, settle: (String, () -> Bool) -> Void) {
    let id = "keyboard-last"
    var snapshot = fixture.device.previewSnapshots[id]!
    snapshot.messages = (0..<70).map {
        .init(id: "preview-scroll-\($0)", role: .assistant, blocks: [.text(text: "用于验收预览滚动的消息 \($0)")])
    }
    snapshot.transcriptItems = snapshot.messages.map { .message(id: $0.id, messageId: $0.id) }
    snapshot.transcriptMessageIdentities = snapshot.messages.map { .init(id: $0.id, messageId: $0.id) }
    snapshot.transcriptTurns = []
    snapshot.transcriptOutline = []
    fixture.device.keepPreviewSnapshot(snapshot)
    let row = fixture.index(id)
    fixture.table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
    fixture.space()
    settle("长会话预览须挂载并显示正文") {
        guard fixture.host.attachedSheet?.isVisible == true, let reading = fixture.model.sheetTab?.reading.table,
              let viewport = reading.scroll?.contentView.bounds, viewport.height > 0 else { return false }
        return (reading.document?.bounds.height ?? 0) > viewport.height * 2
    }
    let panel = fixture.host.attachedSheet!
    let reading = fixture.model.sheetTab!.reading.table
    let clip = reading.scroll!.contentView
    func press(_ code: UInt16, _ symbol: Int) {
        let text = String(UnicodeScalar(symbol)!)
        panel.sendEvent(listCheckKey(panel, code: code, text: text, flags: .function))
        precondition(panel.firstResponder === panel.contentViewController?.view && reading.selectionOutline.isHidden,
                     "阅读滚动不能进入正文条目或显示焦点框")
    }
    press(115, NSHomeFunctionKey)
    let top = clip.bounds.minY
    precondition(top <= 1, "Home 须回到正文开头（当前位置 \(top)）")
    press(125, NSDownArrowFunctionKey)
    let next = clip.bounds.minY
    precondition(next > top, "向下方向键须滚动正文（\(top) → \(next)，视口 \(clip.bounds.height)）")
    press(121, NSPageDownFunctionKey)
    let page = clip.bounds.minY
    precondition(page - next > next - top, "Page Down 须比方向键滚动更远")
    press(116, NSPageUpFunctionKey)
    precondition(clip.bounds.minY < page, "Page Up 须向上滚动正文")
    let beforeUp = clip.bounds.minY
    press(126, NSUpArrowFunctionKey)
    precondition(clip.bounds.minY < beforeUp, "向上方向键须滚动正文")
    panel.sendEvent(listCheckKey(panel, code: 49, text: " "))
    settle("滚动后空格须关闭预览并归还列表焦点") {
        fixture.host.attachedSheet == nil && fixture.host.firstResponder === fixture.table && fixture.table.selectedRow == row
    }
}
#endif
