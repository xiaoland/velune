#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func nativeSideChatPresentationChecks() -> Never {
    NativeCheck.require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive)
    MacNativePersistenceGate.close()
    let device = DeviceStore.preview()
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.start(.open(WindowSeed(conversationID: "sample-0")))
    let source = model.focused
    guard let next = source.store.nextTurn else { NativeCheck.fail("侧聊样本需要执行目标") }
    let target = SideChatTarget(source: device.address(of: "sample-0"), title: "让设置页更安静", opening: .create(next))
    let store = ConversationStore(sideChat: target)
    let tab = ConversationTab(activeStore: store)
    tab.sideChatParentID = source.id
    let conversation = Conversation(id: "side-chat-check", title: "侧聊：让设置页更安静", updatedAtUnixMs: nil,
                                    runtimeID: next.runtimeId, cwd: nil)
    let rows = [
        DeliveredMessage(id: "question", role: .user, blocks: [.text(text: "这项重构从哪里开始？")]),
        DeliveredMessage(id: "answer", role: .assistant, blocks: [.text(text: "先核对输入、正文和窗口的状态归属。")]),
    ]
    store.checkAccess.apply(.init(conversation: conversation, contextRuntimeID: next.runtimeId, modelRecordKey: nil,
                                  runState: .idle, messages: rows,
                                  transcriptItems: rows.map { .message(id: $0.id, messageId: $0.id) },
                                  transcriptMessageIdentities: rows.map { .init(id: $0.id, messageId: $0.id) },
                                  actions: .init(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)))
    let draft = "继续检查输入在两个界面间是否保留。"
    tab.composer.restoreSavedDraft(.init(text: draft, attachments: []))
    tab.find.query = "输入"
    func hasFocusedDraft(in window: NSWindow) -> Bool {
        guard let editor = tab.composer.textView else { return false }
        return editor.window === window && window.firstResponder === editor && editor.string == draft
    }
    model.presentSideChat(tab, as: .split)
    NativeCheck.require(model.focused === tab && model.sheetTab == nil && model.pane(holding: tab.id) != nil,
                 "拆分侧聊后应选中侧聊分栏")

    let pane = EditorColumnViewController(window: model, previewEmpty: false)
    let list = SessionListViewController(window: model)
    let split = NSSplitViewController()
    split.splitView.isVertical = true
    let sidebar = NSSplitViewItem(sidebarWithViewController: list)
    sidebar.minimumThickness = 300
    sidebar.maximumThickness = 300
    split.addSplitViewItem(sidebar)
    split.addSplitViewItem(NSSplitViewItem(viewController: pane))
    let workspace = mount(split, size: .init(width: 1380, height: 680))
    func activity(_ unread: Bool?) {
        let chats = unread.map { [
            SideChatActivity(parentConversationId: "sample-0", sideChatId: conversation.id, choice: .init(), runtimeId: next.runtimeId, unread: false,
                             firstQuestion: "这项重构从哪里开始？"),
            SideChatActivity(parentConversationId: "sample-1", sideChatId: "side-chat:other", choice: .init(), runtimeId: next.runtimeId, unread: $0,
                             firstQuestion: "还需要抽一个新的层吗？")
        ] } ?? []
        device.applyConversationActivity(.init(sideChats: chats, sessions: [], finished: [], cursor: 0))
        list.refresh()
    }
    func index(_ id: String) -> Int? {
        list.snapshot.items.firstIndex { $0.id.selection?.conversation == id }
    }
    func cell(_ id: String) -> SessionListRowCell? {
        guard let i = index(id) else { return nil }
        return list.tableView.view(atColumn: 0, row: i, makeIfNecessary: true) as? SessionListRowCell
    }
    func image(_ id: String, _ identifier: String) -> NSImageView? {
        cell(id)?.subviews.first { $0.identifier?.rawValue == identifier && !$0.isHidden } as? NSImageView
    }
    func toggle(_ id: String) {
        let button = cell(id)?.subviews.first { $0.identifier?.rawValue == "conversation-list-branch" } as? NSButton
        NativeCheck.require(button?.isEnabled == true && button?.isHidden == false)
        button?.performClick(nil)
        list.refresh()
    }
    let first = conversation.id
    let second = "side-chat:other"
    activity(true)
    settle(workspace, "首次挂载分栏后侧聊应保有输入焦点和草稿") { hasFocusedDraft(in: workspace) }
    NativeCheck.require(model.focused === tab)
    NativeCheck.require(!model.savedLayout.panes.values.contains { $0.tabs.contains(tab.id) })
    settle(workspace, "侧聊在分叉树中各占一行") {
        image(first, "conversation-list-side-chat") != nil && image(second, "conversation-list-side-chat") != nil
    }
    let firstRow = NativeCheck.unwrap(index(first), "首条侧聊未出现在分叉树中")
    NativeCheck.require(index("sample-0") == firstRow - 1 && index("sample-2") == firstRow + 1)
    let secondRow = NativeCheck.unwrap(index(second), "第二条侧聊未出现在分叉树中")
    NativeCheck.require(index("sample-1") == secondRow - 1)
    NativeCheck.require(cell(first)?.accessibilityLabel() == "这项重构从哪里开始？")
    NativeCheck.require(image("sample-0", "conversation-list-side-chat") == nil && image("sample-2", "conversation-list-side-chat") == nil)
    let icon = NativeCheck.unwrap(image(first, "conversation-list-side-chat"), "缺少侧聊图标")
    NativeCheck.require(icon.frame.width <= 15 && icon.image?.isTemplate == true)
    NativeCheck.require(icon.toolTip == L10n.text("临时侧聊"))
    for id in [first, second] {
        let row = NativeCheck.unwrap(cell(id), "未挂载侧聊行 \(id)")
        let fields = row.subviews.compactMap { $0 as? NSTextField }
        let title = NativeCheck.unwrap(fields.first { $0.stringValue == row.accessibilityLabel() }, "缺少侧聊标题")
        let font = NativeCheck.unwrap(title.font, "侧聊标题未提供字体")
        let baseline = title.alignmentRect(forFrame: title.frame).minY + title.firstBaselineOffsetFromTop
        let bubble = NativeCheck.unwrap(image(id, "conversation-list-side-chat"), "缺少侧聊图标 \(id)")
        NativeCheck.require(abs(bubble.frame.minY + SideChatIcon.bodyMidY - (baseline - font.capHeight / 2)) <= 0.5,
                            "侧聊气泡主体应对齐标题，尾部不计入居中")
    }
    NativeCheck.require(image(first, "conversation-list-status")?.image == nil && image(second, "conversation-list-status")?.image != nil)
    NativeCheck.require(list.tableView(list.tableView, pasteboardWriterForRow: firstRow) == nil)
    NativeCheck.require(!device.conversations.contains { $0.title.hasPrefix("侧聊：") })
    try! capture(workspace, name: "side-chat-split")
    try! capture(workspace, name: "side-chat-list", sidebar: list.view)
    toggle("sample-0")
    settle(workspace, "侧聊与普通分叉应一起折叠") { index(first) == nil && index("sample-2") == nil && index(second) != nil }
    try! capture(workspace, name: "side-chat-folded", sidebar: list.view)
    toggle("sample-0")
    activity(false)
    settle(workspace, "已读后仍可打开侧聊") { index(first) != nil && index(second) != nil && image(second, "conversation-list-status")?.image == nil }
    try! capture(workspace, name: "side-chat-read", sidebar: list.view)
    toggle("sample-1")
    NativeCheck.require(index(second) == nil)
    activity(true)
    settle(workspace, "新回复应临时展开折叠的分支") { index(second) != nil }
    activity(false)
    settle(workspace, "已读后应恢复原来的折叠状态") { index(second) == nil }
    toggle("sample-1")

    let editorLayout = model.workspace
    let sideRow = index(first)!
    list.tableView.selectRowIndexes(IndexSet(integer: sideRow), byExtendingSelection: false)
    NativeCheck.require(workspace.makeFirstResponder(list.tableView))
    list.tableView.keyDown(with: listCheckKey(workspace, code: 49, text: " "))
    NativeCheck.require(model.isSheetPreview && model.sheetTab?.store === store)
    NativeCheck.require(model.sheetTab?.composer === tab.composer && model.workspace == editorLayout)
    model.closeSheet()
    let (menu, menuIndex) = listPreviewMenu(in: list.tableView, row: sideRow)!
    menu.performActionForItem(at: menuIndex)
    NativeCheck.require(model.isSheetPreview && model.sheetTab?.store === store && model.workspace == editorLayout)
    model.closeSheet()
    listCheckNote("PASS side chat list Space and native menu share the sheet and retain the original pane and draft")

    model.presentSideChat(tab, as: .sheet)
    settle(workspace, "切到 Sheet 后应卸载分栏输入框") { tab.composer.textView?.window !== workspace }
    NativeCheck.require(model.sheetTab === tab && model.pane(holding: tab.id) == nil)
    let controller = ConversationSheetController(window: model, tab: tab)
    let sheet = mount(controller, size: .init(width: 720, height: 520))
    settle(sheet, "侧聊交接到 Sheet 后应保有输入焦点和草稿") { hasFocusedDraft(in: sheet) }
    NativeCheck.require(tab.find.query == "输入")
    try! capture(sheet, name: "side-chat-sheet")

    sheet.contentViewController = nil
    model.presentSideChat(tab, as: .split)
    settle(workspace, "返回分栏后侧聊应恢复输入焦点和草稿") { hasFocusedDraft(in: workspace) }
    NativeCheck.require(model.sheetTab == nil && model.focused === tab)
    NativeCheck.require(tab.find.query == "输入" && source.find.query.isEmpty)
    activity(nil)
    settle(workspace, "侧聊回收后清除所有入口") { index(first) == nil && index(second) == nil && index("sample-2") != nil }
    try! capture(workspace, name: "side-chat-cleared", sidebar: list.view)
    activity(true)
    settle(workspace, "列表入口应能重新出现") { index(second) != nil }
    list.activate(row: NativeCheck.unwrap(index(second), "侧聊入口消失"), flags: [], count: 1)
    settle(workspace, "点击侧聊子行应打开当前主机上对应的侧聊") {
        model.conversationTabs.contains { tab in
            guard case .resume(let id, _)? = tab.store.sideChatContext?.opening else { return false }
            return id == "side-chat:other" && tab.store.device === device
        }
    }
    print("PASS native side chat: split → sheet controller → split; input focus, same tab, draft and find state; no visible window")
    exit(0)
}

@MainActor private func mount(_ controller: NSViewController, size: NSSize) -> NSWindow {
    let window = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: true)
    window.isReleasedWhenClosed = false
    window.isRestorable = false
    window.appearance = NSAppearance(named: CommandLine.arguments.contains("--editor-check-dark") ? .darkAqua : .aqua)
    let view = controller.view
    view.frame = NSRect(origin: .zero, size: size)
    window.contentViewController = controller
    window.setContentSize(size)
    view.wantsLayer = true
    window.effectiveAppearance.performAsCurrentDrawingAppearance {
        view.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    }
    return window
}

@MainActor private func settle(_ window: NSWindow, _ failure: String, until ready: () -> Bool) {
    let deadline = Date().addingTimeInterval(4)
    repeat {
        window.contentView?.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        NativeCheck.require(!window.isVisible && !window.isKeyWindow && NSApp.activationPolicy() == .prohibited)
        if ready() { return }
    } while Date() < deadline
    NativeCheck.fail(failure)
}

@MainActor private func capture(_ window: NSWindow, name: String, sidebar: NSView? = nil) throws {
    let folder = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"]!, isDirectory: true)
    let view = window.contentView!
    // The split view supplies the sidebar background behind the transparent table.
    var rect = view.bounds
    if let sidebar {
        rect = view.convert(sidebar.bounds, from: sidebar)
        if !view.isFlipped { rect.origin.y = rect.maxY - 232 }
        rect.size.height = 232
    }
    let bitmap = view.bitmapImageRepForCachingDisplay(in: rect)!
    view.cacheDisplay(in: rect, to: bitmap)
    try bitmap.representation(using: .png, properties: [:])!.write(to: folder.appendingPathComponent(name + ".png"))
}
#endif
