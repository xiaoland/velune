#if VELUNE_DEV_CHECKS
import AppKit

@MainActor func commandPaletteChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.1)) }
    MacNativePersistenceGate.close()
    checkWorkspacePalette()
    checkPaletteConversationLinks()
    let state = PaletteCheckState()
    let input = PaletteTextField(prompt: "查找会话")
    input.changed = { state.query = $0 }
    input.move = { state.actions.append($0 < 0 ? "up" : "down") }
    input.run = { state.actions.append($0 ? "run-new-tab" : "run") }
    input.cancel = { state.actions.append("cancel") }
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 580, height: 100),
                          styleMask: .borderless, backing: .buffered, defer: false)
    let host = NSView(frame: NSRect(x: 0, y: 0, width: 580, height: 100))
    window.contentView = host
    ToolUI.pin(input, in: host, inset: 12)
    host.layoutSubtreeIfNeeded()
    settle()
    precondition(window.makeFirstResponder(input))
    let editor = input.currentEditor() as! NSTextView
    let commands = [#selector(NSResponder.moveUp(_:)), #selector(NSResponder.moveDown(_:)),
                    #selector(NSResponder.insertNewline(_:)), #selector(NSResponder.cancelOperation(_:))]
    for marked in ["n", "ni", "ni'hao"] {
        editor.setMarkedText(marked, selectedRange: NSRange(location: marked.utf16.count, length: 0),
                             replacementRange: NSRange(location: NSNotFound, length: 0))
        let range = editor.markedRange()
        input.configure(text: state.query, fontSize: 19)
        settle()
        precondition(editor.hasMarkedText() && editor.markedRange() == range && editor.string == marked,
                     "无关视图更新不得取消输入法组字")
        precondition(window.firstResponder === editor && input.superview === host)
        editor.didChangeText()
        settle()
        precondition(state.query.isEmpty && editor.hasMarkedText(), "未提交的拼音不得触发筛选")
        for command in commands {
            precondition(!input.control(input, textView: editor, doCommandBy: command),
                         "组字中的方向键、回车和Escape交还输入法")
        }
        precondition(state.actions.isEmpty)
    }
    editor.insertText("你好", replacementRange: editor.markedRange())
    editor.didChangeText()
    settle()
    precondition(!editor.hasMarkedText() && state.query == "你好", "上屏后同步中文筛选词")
    precondition(FuzzyMatch.score(state.query, ["你好，世界"]) != nil)
    for command in commands { precondition(input.control(input, textView: editor, doCommandBy: command)) }
    precondition(state.actions == ["up", "down", "run", "cancel"])

    state.query = ""
    input.configure(text: "", fontSize: 18)
    settle()
    precondition(input.stringValue.isEmpty && editor.string.isEmpty, "提交后允许外部清空搜索词")
    editor.insertText("English", replacementRange: NSRange(location: 0, length: 0))
    editor.didChangeText()
    settle()
    precondition(state.query == "English")
    state.actions.removeAll()
    let commandReturn = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command,
        timestamp: 0, windowNumber: window.windowNumber, context: nil,
        characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)!
    precondition(input.performKeyEquivalent(with: commandReturn) && state.actions == ["run-new-tab"])

    state.actions.removeAll()
    editor.setSelectedRange(NSRange(location: editor.string.utf16.count, length: 0))
    editor.setMarkedText("zhong", selectedRange: NSRange(location: 5, length: 0),
                         replacementRange: NSRange(location: NSNotFound, length: 0))
    input.configure(text: state.query, fontSize: 19)
    settle()
    precondition(editor.hasMarkedText() && state.query == "English")
    precondition(input.performKeyEquivalent(with: commandReturn) && state.actions.isEmpty)

    FileHandle.standardOutput.write(Data("Palette AppKit marked-text checks passed; no OS IME keyboard input was posted.\n".utf8))
    exit(0)
}

@MainActor private func checkWorkspacePalette() {
    let device = DeviceStore.preview()
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.start(.open(WindowSeed(conversationID: "sample-0")))
    model.tools.move(.composer, to: .builtIn)
    let left = model.focused, leftID = model.focusedPaneID
    model.split(.horizontal, opening: device.address(of: "sample-1"))
    let right = model.focused, rightID = model.focusedPaneID
    let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1240, height: 760),
                        styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
    host.isReleasedWhenClosed = false
    host.isRestorable = false
    let shell = WorkspaceShell(window: host, model: model, previewEmpty: false)
    host.setContentSize(NSSize(width: 1240, height: 760))
    let root = shell.split.view
    let column = shell.split.contentItem.viewController.view
    func child() -> ChildPanel {
        let panels = (host.childWindows ?? []).compactMap { $0 as? ChildPanel }
        precondition(panels.count == 1, "工作区应有独立命令面板子窗口")
        let panel = panels[0]
        precondition(panel.parent === host && panel.canBecomeKey && !panel.canBecomeMain && panel.hasShadow)
        precondition(ChildPanel.commandWindow(for: panel) === host)
        return panel
    }
    func settle() {
        root.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.18))
        root.layoutSubtreeIfNeeded()
        host.childWindows?.forEach { $0.contentView?.layoutSubtreeIfNeeded() }
        precondition(!NSApp.isActive && !host.isVisible)
        precondition((host.childWindows ?? []).allSatisfy { !$0.isVisible && !$0.isKeyWindow })
    }
    func input(line: Int = #line) -> PaletteTextField {
        let panel = child()
        let field = nativeCheckViews(panel.contentView!).compactMap { $0 as? PaletteTextField }.first!
        precondition(field.currentEditor() != nil && panel.firstResponder === field.currentEditor(),
                     "面板应持有键盘焦点，检查行 \(line)")
        precondition(!nativeCheckViews(root).contains { $0 is PaletteTextField })
        return field
    }
    func click(_ point: NSPoint, in window: NSWindow) {
        let event = NSEvent.mouseEvent(with: .leftMouseDown, location: point, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1)!
        precondition(model.handleMouseDown(event) != nil, "外点应继续传递给实际控件")
    }
    func requirePlacement(_ panel: ChildPanel) {
        let bounds = host.convertToScreen(root.convert(root.bounds, to: nil))
        precondition(abs(panel.frame.width - min(580, bounds.width - 16)) < 1
                     && abs(panel.frame.midX - bounds.midX) < 1 && abs(panel.frame.maxY - (bounds.maxY - 48)) < 1,
                     "面板应按整个窗口居中并随窄窗收窄，距顶 48：\(panel.frame)，窗口 \(bounds)")
    }
    settle()
    model.focus(leftID)
    let composer = model.composer(for: left).textView!
    precondition(host.makeFirstResponder(composer))
    let columns = shell.split.splitView.arrangedSubviews.map(\.frame.width)
    model.showPalette(.commands)
    let field = input()
    let panel = child()
    settle()
    _ = input()
    requirePlacement(panel)
    precondition(shell.split.splitView.arrangedSubviews.map(\.frame.width) == columns)
    let originalFrame = panel.frame
    let origin = host.frame.origin
    host.setFrameOrigin(NSPoint(x: origin.x + 70, y: origin.y + 36))
    settle()
    requirePlacement(panel)
    precondition(abs(panel.frame.minX - originalFrame.minX - 70) < 1 && abs(panel.frame.minY - originalFrame.minY - 36) < 1)
    let pane = model.view(of: rightID)!
    let covered = field.convert(NSPoint(x: field.bounds.maxX - 30, y: field.bounds.midY), to: nil)
    let coveredInParent = host.convertFromScreen(panel.convertToScreen(NSRect(origin: covered, size: .zero))).origin
    precondition(pane.bounds.contains(pane.convert(coveredInParent, from: nil)))
    click(covered, in: panel)
    precondition(model.commandTab === left, "点击子窗口右半部不能改变命令目标")
    let outside = pane.convert(NSPoint(x: pane.bounds.maxX - 32, y: pane.bounds.midY), to: nil)

    let editor = field.currentEditor() as! NSTextView
    editor.setMarkedText("nihao", selectedRange: NSRange(location: 5, length: 0),
                         replacementRange: NSRange(location: NSNotFound, length: 0))
    precondition(editor.hasMarkedText() && !field.control(field, textView: editor, doCommandBy: #selector(NSResponder.cancelOperation(_:))))
    precondition(model.palette == .commands && panel.firstResponder === editor)
    editor.unmarkText()
    field.changed("")
    let table = nativeCheckViews(panel.contentView!).compactMap { $0 as? ToolTable }.first!
    precondition(table.numberOfRows > 12)
    let saved = AppearancePreferences.shared.values
    for (height, enlarged) in [(760, false), (420, false), (420, true)] {
        field.move(-1)
        settle()
        if enlarged {
            var large = saved
            large.ui = .extraLarge
            large.zoomPercent = 150
            AppearancePreferences.shared.values = large
        }
        host.setContentSize(NSSize(width: 1240, height: CGFloat(height)))
        settle()
        requirePlacement(panel)
        precondition(field.visibleRect.height >= field.intrinsicContentSize.height - 1, "缩小时须保留搜索框")
        for row in [table.numberOfRows - 1, 0] {
            if row == 0 {
                field.move(1)
                settle()
            }
            let rect = table.rect(ofRow: row)
            let content = panel.contentView!
            let visible = table.convert(rect, to: content)
            precondition(table.selectedRow == row && table.visibleRect.intersection(rect).height >= rect.height - 1
                         && content.bounds.intersection(visible).height >= rect.height - 1,
                         "首末行须完整可见，行 \(visible)，面板 \(content.bounds)，表格视口 \(table.visibleRect)")
        }
    }
    AppearancePreferences.shared.values = saved
    host.setContentSize(NSSize(width: 1240, height: 760))
    settle()
    // Even a model focus change while the panel is open must not retarget the selected command.
    model.focus(rightID)
    precondition(model.commandTab === left)
    field.changed(ShortcutCommand.focusTranscript.title)
    field.run(false)
    settle()
    precondition(model.palette == nil && panel.parent == nil && !panel.isVisible
                 && host.firstResponder === left.reading.table.scrollForCheck?.documentView,
                 "执行转到消息后，必须使用打开面板时的标签页")
    model.showPalette(.commands)
    settle()
    _ = input()
    model.showPalette(.conversations)
    settle()
    input().cancel()
    settle()
    precondition(host.firstResponder === left.reading.table.scrollForCheck?.documentView, "取消二级面板应返回原来的正文")
    precondition(host.makeFirstResponder(composer))
    model.showPalette(.commands)
    settle()
    let outsidePanel = child()
    click(outside, in: host)
    precondition(model.palette == nil && outsidePanel.parent == nil && model.commandTab === right,
                 "点击父窗口应关闭子窗口，并让点击激活右侧")
    let rightTranscript = right.reading.table.scrollForCheck!.documentView!
    precondition(host.makeFirstResponder(rightTranscript))
    settle()
    precondition(host.firstResponder === rightTranscript, "关闭面板不能抢回原控件")
    model.showPalette(.commands)
    settle()
    let next = input()
    next.changed(ShortcutCommand.focusTranscript.title)
    next.run(false)
    settle()
    precondition(model.commandTab === right && host.firstResponder === right.reading.table.scrollForCheck?.documentView)
    model.showPalette(.commands)
    settle()
    let resigning = child()
    precondition(host.makeFirstResponder(composer))
    NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: resigning)
    NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: resigning)
    settle()
    precondition(model.palette == nil && resigning.parent == nil && host.firstResponder === composer,
                 "失去 key 可重入关闭，且不能覆盖新焦点")
    for width in [760, 560] as [CGFloat] {
        host.setContentSize(NSSize(width: width, height: 420))
        settle()
        let columns = shell.split.splitView.arrangedSubviews.map(\.frame.width)
        let window = host.frame.width
        precondition(column.frame.width < 596, "夹具需要比面板更窄的编辑区，实际 \(column.frame.width)")
        model.showPalette(.commands)
        settle()
        let narrow = child()
        _ = input()
        let after = shell.split.splitView.arrangedSubviews.map(\.frame.width)
        precondition(after == columns && host.frame.width == window,
                     "面板不得改变分栏或窗口宽度：\(columns) → \(after)，窗口 \(window) → \(host.frame.width)")
        requirePlacement(narrow)
        model.showPalette(.commands)
        settle()
        precondition(narrow.parent == nil && model.palette == nil, "再次按快捷键关闭")
    }
    model.showPalette(.commands)
    let closing = child()
    NotificationCenter.default.post(name: NSWindow.willCloseNotification, object: host)
    precondition(model.palette == nil && closing.parent == nil && !closing.isVisible, "父窗关闭时应清理子窗")
    model.noteWindowClosed()
    host.contentViewController = nil
    print("PASS palette: child window placement, column widths, original command target, focus and dismissal")
}

@MainActor private func checkPaletteConversationLinks() {
    let uuid = "0199C0DE-0000-7000-8000-00000000000A", lower = uuid.lowercased()
    let velune = PaletteConversationLink(ConversationLink.url(runtimeID: "codex", conversationID: "codex:" + lower).absoluteString)
    precondition(velune?.id == "codex:" + lower && velune?.opensDirectly == true)
    for text in [uuid, " \(lower)\n", "codex://threads/\(lower)", "https://example.com/session/\(lower)?tab=1"] {
        precondition(PaletteConversationLink(text)?.id == lower, "应识别 \(text)")
    }
    precondition(PaletteConversationLink("agents://claude/\(lower)")?.agentURIs == ["agents://claude/\(lower)"])
    for text in ["https://cohub.live/spaces/space-1/sessions/chat-2", "cohub://spaces/space-1/sessions/chat-2"] {
        precondition(PaletteConversationLink(text)?.id == "space-1/chat-2", "应识别 \(text)")
    }
    for text in ["", "修复 \(lower)", "https://example.com/docs", "0199c0de"] {
        precondition(PaletteConversationLink(text) == nil, "普通搜索词不得当作链接：\(text)")
    }
    print("PASS palette links: Velune, xURL, Cohub, bare UUID; plain words still search")
}

@MainActor func checkConversationPaletteSearch(device: DeviceStore, target: String, initialIDs: Set<String>) {
    NativeCheck.require(!initialIDs.contains(target))
    let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let original = model.focused.id
    model.showPalette(.conversations)
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 200),
                          styleMask: .borderless, backing: .buffered, defer: false)
    func settle() {
        window.contentView?.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.015))
        NativeCheck.require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && !window.isVisible && !window.isKeyWindow)
        NativeCheck.require(NSWorkspace.shared.frontmostApplication?.processIdentifier == frontmost)
    }
    func mount(_ model: ConversationWindowModel, mode: PaletteMode) -> PaletteTextField {
        let controller = PaletteController(window: model, mode: mode)
        window.contentViewController = controller
        settle()
        return controller.input
    }
    func type(_ text: String, in input: PaletteTextField, settling: Bool = true) {
        if let editor = input.currentEditor() as? NSTextView {
            editor.insertText(text, replacementRange: NSRange(location: 0, length: editor.string.utf16.count))
            editor.didChangeText()
        } else {
            input.stringValue = text
            input.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: input))
        }
        if settling { settle() }
    }
    let input = mount(model, mode: .conversations)
    let release = DispatchSemaphore(value: 0)
    device.performOnQueue { _ = release.wait(timeout: .now() + 5) }
    type("Synthetic group 5 row 5", in: input)
    RunLoop.main.run(until: Date().addingTimeInterval(0.35))
    type("Synthetic group 4 row 5", in: input)
    release.signal()

    let deadline = Date().addingTimeInterval(20)
    while model.palette != nil && Date() < deadline {
        settle()
        input.run(false)
    }
    NativeCheck.require(model.palette == nil && model.focused.id != original && model.focused.store.selectedConversationID == target,
                 "Return 必须在新标签打开最新查询命中的折叠组会话")
    while model.focused.store.loadedConversationID != target && Date() < deadline { settle() }
    NativeCheck.require(model.focused.store.loadedConversationID == target && !model.focused.store.transcript.rows.isEmpty)
    NativeCheck.require(model.aggregated.searchText.isEmpty && !device.conversations.contains { $0.id == target },
                 "命令面板查询不能改变侧栏搜索或展开会话分组")
    print("PASS palette search: collapsed off-page native conversation, newer query wins, Return opens history in a new tab, sidebar unchanged")

    model.perform(.openConversation)
    let localInput = mount(model, mode: .conversations)
    guard let path = model.list.conversations.first(where: { !$0.archived && $0.cwd?.hasSuffix("/project-0") == true })?.cwd else {
        NativeCheck.fail("路径搜索夹具需要当前页有 project-0 的会话")
    }
    let localIDs = Set(model.list.conversations.filter { $0.cwd == path && !$0.archived }.map(\.id))
    NativeCheck.require(!localIDs.isEmpty, "路径搜索夹具需要当前页的工作目录：\(path)")
    // Enter immediately on the main actor, before the delayed index query can start.
    type(path, in: localInput, settling: false)
    localInput.run(false)
    let selection = model.focused.store.selectedConversationID
    guard model.palette == nil, let selected = selection, localIDs.contains(selected) else {
        NativeCheck.fail("索引返回前，完整工作目录应能匹配已加载的会话：\(localIDs.sorted())，选中：\(selection ?? "无")")
    }

    let preview = DeviceStore.preview()
    let previewWindow = ConversationWindowModel(application: preview, kind: .workspace)
    previewWindow.start(.open(WindowSeed(conversationID: "sample-0")))
    previewWindow.perform(.commandPalette)
    let commandInput = mount(previewWindow, mode: .commands)
    type("model", in: commandInput)
    commandInput.run(false)
    NativeCheck.require(previewWindow.palette == .model, "英文 model 应找到并打开选择模型命令")
    let modelInput = mount(previewWindow, mode: .model)
    type("external-example", in: modelInput)
    modelInput.run(false)
    NativeCheck.require(previewWindow.palette == nil && previewWindow.composerContext().chosenModel == .managed(modelRecordKey: "sample-model"),
                 "应能用与昵称不同的 API 模型 ID 找到并选中提供商模型")
    window.contentView = nil
    print("PASS palette aliases: immediate full-path conversation search (\(selected), present at startup: \(initialIDs.contains(selected))) and model selection by provider API ID")
}

@MainActor private final class PaletteCheckState {
    var query = ""
    var actions: [String] = []
}
#endif
