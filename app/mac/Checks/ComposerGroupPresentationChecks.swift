#if VELUNE_DEV_CHECKS
import AppKit

@MainActor func composerGroupPresentationChecks(window: ConversationWindowModel, left: ConversationTab, right: ConversationTab) {
    precondition(NSApp.activationPolicy() == .prohibited, "离屏呈现检查必须使用 prohibited 激活策略")
    precondition(window.tools[.composer].place == .docked(.bottom), "此呈现检查覆盖底部共享输入面板")
    guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"], !output.isEmpty,
          let leftPane = window.pane(holding: left.id), let rightPane = window.pane(holding: right.id) else {
        fatalError("需要 VELUNE_CHECK_OUTPUT 与两个已挂载的会话组")
    }
    precondition(leftPane.id != rightPane.id && leftPane.selectedID == left.id && rightPane.selectedID == right.id,
                 "两个样本 Tab 必须分别是各自组的当前选择")
    let leftInput = window.composer(for: left), rightInput = window.composer(for: right)
    let leftDraft = leftInput.savedDraft, rightDraft = rightInput.savedDraft
    let leftContext = window.composerContext(for: left), rightContext = window.composerContext(for: right)
    precondition(leftInput !== rightInput && leftDraft.text != rightDraft.text, "需要可区分的独立输入正文")
    precondition(leftContext.nextTurnAgentID != nil && rightContext.nextTurnAgentID != nil
                 && leftContext.nextTurnAgentID != rightContext.nextTurnAgentID,
                 "需要两个不同且已准备完成的执行目标")
    for attachment in leftInput.attachments + rightInput.attachments {
        precondition(FileManager.default.isReadableFile(atPath: attachment.path), "样本附件必须是可读的合成文件")
    }
    let directory = URL(fileURLWithPath: output, isDirectory: true)
    try! FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

    window.tools.bottomHeight = 250
    let controller = EditorColumnViewController(window: window, previewEmpty: false)
    let host = controller.view
    let native = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1280, height: 900),
                          styleMask: [.borderless], backing: .buffered, defer: false)
    native.isReleasedWhenClosed = false
    native.contentViewController = controller
    native.appearance = NSAppearance(named: CommandLine.arguments.contains("--editor-check-dark") ? .darkAqua : .aqua)
    native.setContentSize(NSSize(width: 1280, height: 900))
    host.wantsLayer = true
    host.effectiveAppearance.performAsCurrentDrawingAppearance {
        host.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    }
    defer { native.contentView = nil }

    func assertOffscreen() {
        precondition(NSApp.activationPolicy() == .prohibited && !native.isVisible && !native.isKeyWindow && !native.isMainWindow,
                     "呈现检查不得显示或激活宿主窗口")
    }
    func settle() {
        assertOffscreen()
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        host.layoutSubtreeIfNeeded()
        assertOffscreen()
    }
    func wait(_ message: @autoclosure () -> String, until condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(5)
        repeat {
            settle()
            if condition() { return }
        } while Date() < deadline
        preconditionFailure(message())
    }
    func editors(in view: NSView) -> [ComposerTextView] {
        (view as? ComposerTextView).map { [$0] } ?? view.subviews.flatMap { editors(in: $0) }
    }
    func liveAnchor(_ pane: Pane) -> NSView? {
        guard let anchor = window.view(of: pane.id), anchor.window === native,
              anchor.isDescendant(of: host), anchor.bounds.width > 100, anchor.bounds.height > 100 else { return nil }
        return anchor
    }
    wait("生产窗格或 ComposerTextView 未进入离屏宿主") {
        liveAnchor(leftPane) != nil && liveAnchor(rightPane) != nil && editors(in: host).count == 1
    }
    precondition(window.window === native, "窗口命中测试必须读取实际生产视图注册的锚点")
    var observations = [
        "覆盖：原生编辑列与底部停靠输入区的离屏 NSWindow；1280×900。",
        "输入：构造 NSEvent，仅调用生产 handleMouseDown 本地事件入口；没有物理鼠标、系统事件派发或 AX 操作。",
        "窗口：prohibited；未调用 orderFront、makeKey、show 或激活应用。",
    ]

    func selectAndCheck(_ tab: ConversationTab, pane: Pane, label: String, expected: ComposerContext) {
        guard let anchor = liveAnchor(pane) else { fatalError("生产组锚点已失效") }
        let location = anchor.convert(NSPoint(x: anchor.bounds.midX, y: anchor.bounds.midY), to: nil)
        guard let event = NSEvent.mouseEvent(with: .leftMouseDown, location: location, modifierFlags: [],
                                            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: native.windowNumber,
                                            context: nil, eventNumber: 1, clickCount: 1, pressure: 1) else {
            fatalError("无法构造本地组点击事件")
        }
        precondition(event.window === native && anchor.bounds.contains(anchor.convert(event.locationInWindow, from: nil)),
                     "构造事件必须属于离屏宿主且命中真实生产锚点")
        precondition(window.handleMouseDown(event) === event, "普通组点击应保留事件继续传递")
        precondition(window.focusedPaneID == pane.id && window.focused === tab, "本地左键入口没有切换到目的组")
        wait({
            let mounted = editors(in: host)
            let details = mounted.map { editor in
                let bound = (editor.delegate as? ComposerEditorController)?.model
                return "expected=\(expected.model.id), bound=\(String(describing: bound?.id)), "
                    + "ownsView=\(expected.model.textView === editor), attached=\(editor.window === native), "
                    + "matchesDraft=\(editor.string == expected.model.submission)"
            }
            let current = window.composer(for: tab)
            return "原生输入绑定未跟随组焦点：\(label)，focused=\(window.focused.id == tab.id)，current=\(current.id)，"
                + "\(mounted.count) 个编辑器，\(details.joined(separator: "；"))"
        }()) {
            let mounted = editors(in: host)
            guard mounted.count == 1, let editor = mounted.first,
                  let coordinator = editor.delegate as? ComposerEditorController else { return false }
            return editor.window === native && coordinator.model === expected.model
                && editor.string == expected.model.submission && expected.model.textView === editor
        }
        let actual = window.composerContext()
        precondition(actual.tab === tab && actual.model === expected.model
                     && actual.nextTurnAgentID == expected.nextTurnAgentID
                     && actual.nextTurnModel == expected.nextTurnModel
                     && actual.chosenModel == expected.chosenModel
                     && actual.nextTurnEffort == expected.nextTurnEffort,
                     "目的组的执行配置没有恢复")
        precondition(leftInput.savedDraft == leftDraft && rightInput.savedDraft == rightDraft,
                     "切换组不得改变任一输入正文或附件")
        guard let editor = editors(in: host).first else { fatalError("缺少生产原生编辑器") }
        let editorFrame = host.convert(editor.bounds, from: editor)
        precondition(editorFrame.width > 100 && editorFrame.height > 0 && host.bounds.intersects(editorFrame),
                     "原生编辑器必须实际排版在完整布局中")
        host.displayIfNeeded()
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("无法生成完整布局位图") }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { fatalError("无法编码完整布局 PNG") }
        try! png.write(to: directory.appendingPathComponent("composer-group-\(label).png"))
        let drawerHeight = controller.bottom.view.bounds.height
        let scroll = editor.enclosingScrollView
        let composerHeight = scroll?.superview?.bounds.height ?? 0
        let editorHeight = scroll?.bounds.height ?? 0
        func heights(_ view: NSView?) -> String {
            guard let view else { return "" }
            if view === controller.bottom.view { return "\(type(of: view))=\(view.bounds.height)" }
            return "\(type(of: view))=\(view.bounds.height) → " + heights(view.superview)
        }
        precondition(abs(drawerHeight - composerHeight) <= 1 && editorHeight > drawerHeight / 3,
                     "底部抽屉须把可用高度给输入区：\(heights(scroll))")
        observations.append("\(label)：本地组点击 → focused Tab \(tab.id)；原生编辑器绑定当前输入对象；原生正文 \(editor.string.count) 字，附件 \(actual.model.attachments.count)；runtime=\(actual.nextTurnAgentID ?? "nil")，effort=\(actual.nextTurnEffort ?? "default")。")
        assertOffscreen()
    }

    for _ in 0..<2 {
        selectAndCheck(left, pane: leftPane, label: "left", expected: leftContext)
        selectAndCheck(right, pane: rightPane, label: "right", expected: rightContext)
    }
    try! observations.joined(separator: "\n").write(to: directory.appendingPathComponent("composer-group-presentation.txt"), atomically: true, encoding: .utf8)
    FileHandle.standardError.write(Data("PASS offscreen production pane clicks restore native composer text, attachments and execution choices across groups; left/right layout PNGs saved (local event handler coverage, not system mouse or AX)\n".utf8))
}
#endif
