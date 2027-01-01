#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor enum ShellMotionUpdates {
    enum Surface: String, Hashable { case editor, tabs, pane, list, dock, nativeScroll, proxyScroll }
    static var counts: [Surface: Int]?

    static func note(_ surface: Surface) { counts?[surface, default: 0] += 1 }
}

@MainActor private func seedShellMotionTranscript(_ device: DeviceStore, id: String) {
    var snapshot = device.previewSnapshots[id]!
    snapshot.messages = []
    snapshot.transcriptTurns = []
    snapshot.transcriptItems = []
    snapshot.transcriptOutline = []
    for index in 0..<48 {
        let user = "user-\(index)", work = "work-\(index)", reply = "reply-\(index)", turn = "turn-\(index)"
        snapshot.messages += [
            .init(id: user, role: .user, blocks: [.text(text: "Review the workspace update and identify the places where a collapsed area can affect the other panes. Include checks for restoring the previous layout after reopening.")]),
            .init(id: work, role: .assistant, blocks: [.tool(toolId: "tool-\(index)", title: "Inspect workspace traces", state: .completed,
                output: .inline(text: "AppKit: validated split widths and window restoration.\nSwiftUI: checked the editor, sidebar and menu observers."), linkedConversationId: nil)]),
            .init(id: reply, role: .assistant, blocks: [.text(text: """
                ### Workspace layout review

                The editor keeps its reading position while the sidebar is moving. The selected conversation stays in its original tab and can be revealed when the sidebar returns.

                - Record the previous sidebar width and preserve manual scrolling.
                - Check that the focused tab and its transcript still match after the update.

                ```swift
                let anchor = captureReadingPosition()
                applyWorkspaceLayout()
                restoreReadingPosition(anchor)
                ```
                """)])
        ]
        snapshot.transcriptTurns.append(.init(id: turn, userMessageId: user, segments: [TranscriptSegment(id: turn, workMessageIds: [work], workSteps: [], workStatus: [], live: nil, reply: (reply as String?).map { TranscriptBlockRange(id: $0, messageId: $0, start: 0, end: UInt32.max) }, isRunning: false, showsTurnDetails: true)], durationMs: 80, isRunning: false, canFork: false, outcome: .completed, settings: nil, usage: nil))
        snapshot.transcriptItems += [.message(id: user, messageId: user), .work(turnId: turn, segmentId: turn), .message(id: reply, messageId: reply)]
        snapshot.transcriptOutline.append(.init(id: user, messageId: user))
    }
    snapshot.transcriptMessageIdentities = snapshot.messages.map { .init(id: $0.id, messageId: $0.id) }
    device.keepPreviewSnapshot(snapshot)
}

@MainActor private func checkSplitSizes() {
    for axis in [PaneSplit.Axis.horizontal, .vertical] {
        let split = PaneSplitView(axis: axis, fractions: [0.75, 0.25])
        let a = NSView(), b = NSView()
        split.addSubview(a)
        split.addSubview(b)
        func resize(_ length: CGFloat) -> [CGFloat] {
            split.setFrameSize(axis == .horizontal ? NSSize(width: length, height: 400) : NSSize(width: 400, height: length))
            split.layoutSubtreeIfNeeded()
            return split.subviews.map { axis == .horizontal ? $0.frame.width : $0.frame.height }
        }
        let line = split.dividerThickness
        NativeCheck.require(resize(1280 + line) == [960, 320])
        let small = resize(800 + line)
        NativeCheck.require(small == [600, 200], "缩窗应保持用户设置的比例")
        split.setPosition(small[0], ofDividerAt: 0)
        NativeCheck.require(resize(800 + line) == small, "在原处开始拖动时分隔线不应跳变")
        split.setPosition(700, ofDividerAt: 0)
        NativeCheck.require(resize(800 + line) == small, "已较窄的窗格不能继续被拖窄")
        NativeCheck.require(resize(400 + line) == [300, 100])
        NativeCheck.require(resize(1280 + line) == [960, 320], "放大后恢复用户原有比例")
        split.fractions = [0.6, 0.3, 0.1]
        split.addSubview(NSView())
        NativeCheck.require(resize(1400 + 2 * line) == [840, 420, 140], "三栏也应保留用户设置的比例")
    }
    let split = BottomSplitView(frame: NSRect(x: 0, y: 0, width: 800, height: 400))
    split.addSubview(NSView())
    split.addSubview(NSView())
    split.applyHeight()
    let frames = split.subviews.map(\.frame)
    split.setFrameSize(.init(width: 800, height: 0))
    NativeCheck.require(split.subviews.allSatisfy { $0.frame.maxY == 0 }, "折叠期间不能在容器外放置工具栏")
    split.setFrameSize(.init(width: 800, height: 400))
    NativeCheck.require(split.subviews.map(\.frame) == frames)
}

@MainActor func shellMotionChecks() -> Never {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    _ = NSApplication.shared
    if NSApp.activationPolicy() != .prohibited { _ = NSApp.setActivationPolicy(.prohibited) }
    NativeCheck.require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive)
    MacNativePersistenceGate.close()
    checkSplitSizes()
    let device = DeviceStore.preview()
    let id = seedShellMotionList(device)
    seedShellMotionTranscript(device, id: id)
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.start(.open(WindowSeed(conversationID: id)))
    let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1240, height: 780),
                        styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
    host.isReleasedWhenClosed = false; host.isRestorable = false
    let shell = WorkspaceShell(window: host, model: model, previewEmpty: false)
    host.setContentSize(NSSize(width: 1240, height: 780))
    let split = shell.split
    func run(_ seconds: TimeInterval) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
        NativeCheck.require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && NSApp.windows.allSatisfy { !$0.isVisible })
    }
    for _ in 0..<10 { split.view.layoutSubtreeIfNeeded(); run(0.05) }

    let sidebar = split.sidebarItem.viewController.view
    let editor = split.contentItem.viewController.view
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    let reading = model.focused.reading.table
    guard let table = descendants(sidebar).compactMap({ $0 as? NSTableView }).first,
          let transcript = reading.scrollForCheck, table.numberOfRows == 60,
          model.focused.store.loadedConversationID == id, model.focused.store.transcript.rows.count == 144,
          let document = transcript.documentView, document.bounds.height > 5 * transcript.contentSize.height
    else { NativeCheck.fail("离屏负载未挂载 60 行会话与 144 条消息") }
    split.animateOffscreenForCheck = true
    var tableLayouts: [Double] = []
    let tableClass: AnyClass = type(of: table)
    let layoutSelector = #selector(NSView.layout)
    let layoutMethod = class_getInstanceMethod(tableClass, layoutSelector)!
    let originalLayout = method_getImplementation(layoutMethod)
    let runLayout = unsafeBitCast(originalLayout, to: (@convention(c) (AnyObject, Selector) -> Void).self)
    let measuredLayout: @convention(block) (NSTableView) -> Void = { view in
        let start = CACurrentMediaTime()
        runLayout(view, layoutSelector)
        if view === table { tableLayouts.append((CACurrentMediaTime() - start) * 1000) }
    }
    let replacementLayout = imp_implementationWithBlock(measuredLayout)
    class_replaceMethod(tableClass, layoutSelector, replacementLayout, method_getTypeEncoding(layoutMethod))

    func held(_ label: String, expectedReflows: Int, _ work: () -> Void) {
        var turns: [Double] = []
        var animationTurns: [Double] = []
        var reflows: [Double] = []
        var reflowsDuringMotion = 0
        var preAnimation: Double?
        var preUpdates: [ShellMotionUpdates.Surface: Int]?
        var previousWidth = transcript.contentView.bounds.width
        let startWidth = previousWidth
        var woke = CACurrentMediaTime()
        let wake = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.afterWaiting.rawValue, true, CFIndex.min) { _, _ in woke = CACurrentMediaTime() }
        let rest = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.beforeWaiting.rawValue, true, CFIndex.max) { _, _ in
            let tick = (CACurrentMediaTime() - woke) * 1000
            turns.append(tick)
            let width = transcript.contentView.bounds.width
            if previousWidth != width { animationTurns.append(tick); previousWidth = width }
        }
        run(0.05)
        CFRunLoopAddObserver(CFRunLoopGetMain(), wake, .commonModes)
        CFRunLoopAddObserver(CFRunLoopGetMain(), rest, .commonModes)
        let start = CACurrentMediaTime()
        woke = start
        let anchor = reading.readingAnchorForCheck
        tableLayouts.removeAll(keepingCapacity: true)
        ShellMotionUpdates.counts = [:]
        split.willAnimateForCheck = {
            preAnimation = (CACurrentMediaTime() - woke) * 1000
            preUpdates = ShellMotionUpdates.counts
        }
        reading.didReflowForCheck = {
            reflows.append($0 * 1000)
            if WorkspaceSplitController.areasMoving(in: host) { reflowsDuringMotion += 1 }
        }
        work()
        run(0.65)
        split.willAnimateForCheck = nil
        reading.didReflowForCheck = nil
        CFRunLoopRemoveObserver(CFRunLoopGetMain(), wake, .commonModes)
        CFRunLoopRemoveObserver(CFRunLoopGetMain(), rest, .commonModes)
        let frames = animationTurns.sorted()
        note(String(format: "MOTION %@: pre %.2fms, table layout peak %.2fms, peak %.2fms, reflows %d / %.2fms, frames %d median %.2fms max %.2fms",
                    label, preAnimation ?? 0, tableLayouts.max() ?? 0, turns.max() ?? 0, reflows.count, reflows.reduce(0, +),
                    frames.count, frames.isEmpty ? 0 : frames[frames.count / 2], frames.last ?? 0))
        let updates = ShellMotionUpdates.counts ?? [:]
        ShellMotionUpdates.counts = nil
        for surface in [ShellMotionUpdates.Surface.editor, .tabs, .pane, .list, .dock, .proxyScroll] {
            if updates[surface, default: 0] != 0 {
                fail("\(label): \(surface.rawValue) 更新 \(updates[surface, default: 0]) 次，动画前 \(preUpdates?[surface] ?? 0) 次")
            }
        }
        if preAnimation == nil || frames.count < 2 { fail("\(label): 未执行分栏动画") }
        if reflows.count != expectedReflows || reflowsDuringMotion != 0 {
            fail("\(label): 重排 \(reflows.count) 次，其中动画期间 \(reflowsDuringMotion) 次，视口 \(startWidth) → \(previousWidth)")
        }
        let clipWidth = transcript.contentView.bounds.width
        let settledWidth = TranscriptRowLayout.column(for: clipWidth).width
        if reading.contentWidthForCheck != settledWidth || document.bounds.width != clipWidth {
            fail("\(label): 没有按最终视口 \(clipWidth) 排版（当前列宽 \(reading.contentWidthForCheck)，应为 \(settledWidth)）")
        }
        if let anchor, let actual = reading.readingAnchorForCheck,
           anchor.id == actual.id, abs(anchor.offset - actual.offset) <= 0.5 / host.backingScaleFactor {
            return
        }
        fail("\(label): 阅读锚点改变，\(String(describing: anchor)) → \(String(describing: reading.readingAnchorForCheck))")
    }

    func listed() -> Bool { descendants(sidebar).contains { $0.identifier?.rawValue == "conversation-list-new" } }
    func fail(_ message: String) -> Never { note("FAIL shell motion: \(message)"); exit(1) }
    func moveReadingAwayFromBottom() {
        reading.positionReadingForCheck(on: "reply-16")
        run(0.20)
        NativeCheck.require(!reading.isFollowing && reading.readingAnchorForCheck?.id == "reply-16")
    }
    NativeCheck.require(listed(), "the sidebar starts with the list")
    note("WORKLOAD 60 conversations, 48 turns, 144 messages; split \(split.splitView.bounds.size), sidebar \(sidebar.frame.width), transcript \(transcript.contentView.bounds.size)")
    moveReadingAwayFromBottom()
    for round in 1...3 {
        table.scrollRowToVisible(0)
        run(0.15)
        NativeCheck.require(!table.visibleRect.intersects(table.rect(ofRow: 59)), "每轮展开须从远离目标行的位置开始")
        held("Hide Sidebar #\(round)", expectedReflows: 0) { split.toggleSidebar(nil) }
        if !split.sidebarItem.isCollapsed || model.tools.isOpen(.left) { fail("Hide Sidebar must collapse the area") }
        if !listed() { fail("a collapsed sidebar keeps the list") }
        held("Show Sidebar #\(round)", expectedReflows: 0) { split.toggleSidebar(nil) }
        if split.sidebarItem.isCollapsed || model.tools.tools(in: .left) != [.list] { fail("Show Sidebar must bring the list back") }
        if !table.visibleRect.contains(table.rect(ofRow: 59)) { fail("展开后必须定位到会话列表的第 60 行") }
    }
    class_replaceMethod(tableClass, layoutSelector, originalLayout, method_getTypeEncoding(layoutMethod))
    imp_removeBlock(replacementLayout)
    host.setContentSize(NSSize(width: 900, height: 780))
    split.view.layoutSubtreeIfNeeded()
    run(0.4)
    moveReadingAwayFromBottom()
    held("Hide Sidebar narrow", expectedReflows: 1) { split.toggleSidebar(nil) }
    held("Show Sidebar narrow", expectedReflows: 1) { split.toggleSidebar(nil) }

    var rapidReflows = 0
    reading.didReflowForCheck = { _ in rapidReflows += 1 }
    split.toggleSidebar(nil)
    run(0.08)
    if !WorkspaceSplitController.areasMoving(in: host) { fail("反向前应有正在进行的动画") }
    split.toggleSidebar(nil)
    run(0.60)
    reading.didReflowForCheck = nil
    if rapidReflows != 0 || WorkspaceSplitController.areasMoving(in: host)
        || reading.contentWidthForCheck != TranscriptRowLayout.column(for: transcript.contentView.bounds.width).width {
        fail("快速回到原宽度必须结束动画并保留原排版")
    }
    let beforeDrag = reading.readingAnchorForCheck
    let startWidths = split.splitView.arrangedSubviews.map { $0.frame.width }
    split.splitView.setPosition(320, ofDividerAt: 0)
    split.view.layoutSubtreeIfNeeded()
    (split.splitView as? WindowSplitView)?.dragEnded?(startWidths)
    run(0.35)
    NativeCheck.require(reading.contentWidthForCheck == TranscriptRowLayout.column(for: transcript.contentView.bounds.width).width
                 && beforeDrag?.id == reading.readingAnchorForCheck?.id && beforeDrag?.offset == reading.readingAnchorForCheck?.offset,
                 "直接调整分栏须更新排版并保留锚点")
    NativeCheck.require(model.savedLayout.tools.leftWidth == Double(sidebar.frame.width), "分栏宽度须进入恢复布局")

    let grid = descendants(editor).compactMap { $0 as? EditorColumnView }.first!
    func checkComposer(_ place: ToolPlace, bottom: Bool, panes: Bool, shared: Bool) {
        let choice = ToolChoice.place(place)
        NativeCheck.require(model.tools.panesHaveComposer == panes && model.tools.sharesComposer == shared
                     && model.choice(for: .composer) == choice, "工具归属与可见性须在同一次变更更新")
        run(0.35)
        let checked = model.placeMenuItem(for: .composer).submenu?.items.filter { $0.state == .on }.map(\.title)
        let title = ToolChoice.all(for: .composer).first { $0.choice == choice }?.title
        NativeCheck.require(checked == title.map { [$0] }, "工具位置菜单须更新当前选项")
        NativeCheck.require((grid.bottomArea != nil) == bottom, "底区须随布局即时挂载或移除")
        if let area = grid.bottomArea {
            NativeCheck.require(descendants(area).compactMap { $0 as? ToolHeaderView }.allSatisfy(\.isHiddenOrHasHiddenAncestor),
                         "底部单独的输入区保留原展示")
        }
        let paneEditors = descendants(grid.grid).compactMap { $0 as? ComposerTextView }
        NativeCheck.require(paneEditors.isEmpty != panes, "编辑窗格须随输入区归属保留或移除输入框")
    }
    model.choose(.place(.docked(.bottom)), for: .composer)
    checkComposer(.docked(.bottom), bottom: true, panes: false, shared: true)
    model.tools.toggleEditorOnly()
    NativeCheck.require(model.tools.isEditorOnly)
    checkComposer(.docked(.bottom), bottom: false, panes: false, shared: false)
    model.tools.toggleEditorOnly()
    NativeCheck.require(!model.tools.isEditorOnly)
    checkComposer(.docked(.bottom), bottom: true, panes: false, shared: true)
    model.choose(.place(.window), for: .composer)
    checkComposer(.window, bottom: false, panes: false, shared: true)
    model.choose(.place(.builtIn), for: .composer)
    checkComposer(.builtIn, bottom: false, panes: true, shared: false)
    for (kind, item) in [(ToolWindowKind.outline, ConversationToolbar.Item.outline),
                         (.agents, .subAgents), (.backgroundTasks, .backgroundTasks)] {
        let button = host.toolbar?.items.first { $0.itemIdentifier == item.identifier }?.view as? NSButton
        model.tools.move(kind, to: .docked(.right))
        run(0.35)
        NativeCheck.require(!split.inspectorItem.isCollapsed && (button == nil || button?.state == .on))
        model.tools.collapse(.right)
        run(0.35)
        NativeCheck.require(split.inspectorItem.isCollapsed && (button == nil || button?.state == .off))
        model.tools.move(kind, to: .window)
        run(0.08)
        NativeCheck.require(NSApp.windows.contains { ($0 as? ToolWindow)?.kind == kind && model.detached.isHost($0) })
        if kind == .outline {
            let choices = model.placeMenu(for: kind, includingCurrent: false).items
            NativeCheck.require(choices.contains { $0.title == L10n.text("弹出") } && choices.contains { $0.title == L10n.text("就地折叠") },
                         "独立大纲不能丢失两个内建呈现选项")
            let entry = choices.first { $0.title == L10n.text("就地折叠") }!
            NativeCheck.require(NSApp.sendAction(entry.action!, to: entry.target, from: entry))
            NativeCheck.require(model.choice(for: kind) == .outline(.inPlace))
        } else { model.tools.move(kind, to: .builtIn) }
        NativeCheck.require(!NSApp.windows.contains { ($0 as? ToolWindow)?.kind == kind && model.detached.isHost($0) })
    }
    note("PASS shell motion: stable reading anchor and centered width, isolated view updates, composer placement, menu choice and editor-only")
    split.animateOffscreenForCheck = false
    model.tools = ToolWindowLayout()
    model.tools.move(.outline, to: .docked(.right))
    run(0.3)
    let inspector = split.inspectorItem.viewController.view
    func visibleHeaders(in area: NSView) -> [ToolHeaderView] {
        descendants(area).compactMap { $0 as? ToolHeaderView }.filter { !$0.isHiddenOrHasHiddenAncestor }
    }
    if visibleHeaders(in: inspector).map(\.kind) != [.outline] {
        fail("A single docked outline must have one visible panel header")
    }
    let before = descendants(sidebar).count
    var after = before
    model.tools.move(.outline, to: .docked(.left))
    RunLoop.main.afterViewsUpdate { after = descendants(sidebar).count }
    run(0.3)
    if after == before { fail("the area's views follow the tools before the split moves (\(before) views either way)") }
    let headers = visibleHeaders(in: sidebar)
    let create = descendants(sidebar).first { $0.identifier?.rawValue == "conversation-list-new" }
    NativeCheck.require(headers.count == 2 && Set(headers.map(\.kind)) == [.list, .outline], "共享侧栏的两个工具都须显示标题")
    guard let listHeader = headers.first(where: { $0.kind == .list }), create?.isDescendant(of: listHeader) == true else {
        fail("New session must be in the shared dock header")
    }
    let originalAppearance = AppearancePreferences.shared.values
    var zoomed = originalAppearance
    zoomed.zoomPercent = 125
    AppearancePreferences.shared.values = zoomed
    run(0.12)
    let expectedHeaderHeight = PaneChrome.barHeight(for: zoomed) + PaneChrome.separatorHeight
    for header in headers {
        NativeCheck.require(abs(header.bounds.height - expectedHeaderHeight) < 0.5, "工具标题须与标签栏一起缩放")
    }
    AppearancePreferences.shared.values = originalAppearance
    for (side, area) in [(DockSide.left, sidebar), (.right, inspector)] {
        for kind in ToolWindowKind.allCases {
            var layout = ToolWindowLayout()
            layout[.list].shown = false
            layout.move(kind, to: .docked(side))
            model.tools = layout
            run(0.12)
            guard let header = visibleHeaders(in: area).first, visibleHeaders(in: area).count == 1, header.kind == kind
            else { fail("\(kind) needs one header when alone on the \(side)") }
            NativeCheck.require(header.isOpaque)
            if kind == .backgroundTasks {
                let refresh = descendants(header).compactMap { $0 as? WorkspaceActionButton }
                NativeCheck.require(refresh.count == 3, "侧边的刷新动作须在共享标题内")
            }
        }
        var layout = ToolWindowLayout()
        for kind in ToolWindowKind.allCases { layout.move(kind, to: .docked(side)) }
        model.tools = layout
        run(0.12)
        let all = visibleHeaders(in: area).map(\.kind)
        NativeCheck.require(all.count == ToolWindowKind.allCases.count && Set(all) == Set(ToolWindowKind.allCases))
    }
    note("PASS shared dock chrome: five tools alone and stacked on both sides; zoom follows the shared height")
    model.tools = ToolWindowLayout()
    run(0.3)

    func pass(_ label: String, _ view: NSView, widths: [CGFloat]) {
        var costs: [Double] = []
        for width in widths {
            view.setFrameSize(NSSize(width: width, height: view.frame.height))
            let start = CACurrentMediaTime()
            view.layoutSubtreeIfNeeded()
            costs.append((CACurrentMediaTime() - start) * 1000)
        }
        let sorted = costs.sorted()
        note(String(format: "LAYOUT %@: median %.2fms, worst %.2fms over %d widths", label, sorted[sorted.count / 2], sorted.last ?? 0, costs.count))
    }
    let steps = (0...30).map { CGFloat($0) / 30 }
    pass("sidebar", sidebar, widths: steps.map { 280 - 90 * $0 })
    pass("editor", editor, widths: steps.map { 900 + 280 * $0 })
    var positions: [Double] = []
    for step in steps {
        let start = CACurrentMediaTime()
        split.splitView.setPosition(280 - 90 * step, ofDividerAt: 0)
        split.splitView.layoutSubtreeIfNeeded()
        positions.append((CACurrentMediaTime() - start) * 1000)
    }
    let sorted = positions.sorted()
    note(String(format: "LAYOUT whole split: median %.2fms, worst %.2fms", sorted[sorted.count / 2], sorted.last ?? 0))

    host.toolbar = nil
    host.contentViewController = nil
    host.close()
    withExtendedLifetime(shell) {}
    note("PASS shell motion: measured")
    exit(0)
}
#endif
