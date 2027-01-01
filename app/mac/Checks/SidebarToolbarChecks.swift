#if VELUNE_DEV_CHECKS
import AppKit
import ObjectiveC

@MainActor private final class SidebarToolbarCheckWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refusePresentation() -> Never {
        FileHandle.standardError.write(Data("FAIL sidebar toolbar: presentation requested\n".utf8)); exit(1)
    }
    override func makeKey() { refusePresentation() }
    override func makeMain() { refusePresentation() }
    override func makeKeyAndOrderFront(_ sender: Any?) { refusePresentation() }
    override func orderFront(_ sender: Any?) { refusePresentation() }
    override func orderBack(_ sender: Any?) { refusePresentation() }
    override func orderFrontRegardless() { refusePresentation() }
    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) {
        if place != .out { refusePresentation() }
        super.order(place, relativeTo: otherWin)
    }
}

@MainActor func sidebarToolbarChecks() -> Never {
    func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("FAIL sidebar toolbar: \(message)\n".utf8)); exit(1)
    }
    func require(_ value: @autoclosure () -> Bool, _ message: String) {
        if !value() { fail(message) }
    }
    guard let path = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else { fail("missing private output") }
    let directory = URL(fileURLWithPath: path).standardizedFileURL.resolvingSymlinksInPath()
    require(directory.path.hasPrefix("/private/tmp/") || directory.path.hasPrefix("/tmp/"), "output must be private temporary data")
    _ = NSApplication.shared
    if NSApp.activationPolicy() != .prohibited { _ = NSApp.setActivationPolicy(.prohibited) }
    require(NSApp.activationPolicy() == .prohibited, "activation policy must actually prohibit activation")
    var activations = 0, keys = 0, mains = 0, systemActivations = 0
    let active = NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in activations += 1 }
    let key = NotificationCenter.default.addObserver(forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main) { _ in keys += 1 }
    let main = NotificationCenter.default.addObserver(forName: NSWindow.didBecomeMainNotification, object: nil, queue: .main) { _ in mains += 1 }
    let system = NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main) { notification in
        if (notification.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication)?.processIdentifier == ProcessInfo.processInfo.processIdentifier { systemActivations += 1 }
    }
    defer {
        NotificationCenter.default.removeObserver(active); NotificationCenter.default.removeObserver(key); NotificationCenter.default.removeObserver(main)
        NSWorkspace.shared.notificationCenter.removeObserver(system)
    }
    var windows: [SidebarToolbarCheckWindow] = []
    func safe() {
        require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && !NSRunningApplication.current.isActive,
                "activation is forbidden throughout the native check")
        require(activations == 0 && keys == 0 && mains == 0 && systemActivations == 0, "unexpected application/key/main activation")
        require(NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier,
                "the background check must never become frontmost")
        for window in NSApp.windows {
            require(!window.isVisible && !window.isKeyWindow && !window.isMainWindow, "a window became visible, key or main")
            if !windows.contains(where: { $0 === window }) {
                let origin = class_getImageName(type(of: window)).map { String(cString: $0) } ?? ""
                require(origin.hasPrefix("/System/Library/"), "unexpected non-system window")
            }
        }
    }
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.08)); safe() }
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    func identifiers(_ root: Any) -> Set<String> {
        var visited = Set<ObjectIdentifier>(), result = Set<String>()
        func visit(_ value: Any) {
            if let view = value as? NSView, let id = view.identifier?.rawValue { result.insert(id) }
            guard let ax = value as? NSAccessibilityProtocol else { return }
            let object = value as AnyObject
            guard visited.insert(ObjectIdentifier(object)).inserted else { return }
            if let id = ax.accessibilityIdentifier(), !id.isEmpty { result.insert(id) }
            for child in ax.accessibilityChildren() ?? [] { visit(child) }
            if let view = value as? NSView { for child in view.subviews { visit(child) } }
        }
        visit(root)
        return result
    }
    let preferences = UserDefaults.standard.volatileDomain(forName: UserDefaults.argumentDomain)
    var synthetic = preferences
    synthetic.removeValue(forKey: "toolbarButtonsHidden")
    let journey = CommandLine.arguments.contains("--workspace-screenshots")
    synthetic["toolbarButtonOrder"] = [String]()
    UserDefaults.standard.setVolatileDomain(synthetic, forName: UserDefaults.argumentDomain)
    var evidence: [[String: Any]] = []
    for dark in [false, true] {
        NSApp.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let device = DeviceStore.preview()
        let model = ConversationWindowModel(application: device, kind: .workspace)
        model.focused.store.selectConversation(id: "sample-0")
        let window = SidebarToolbarCheckWindow(contentRect: NSRect(x: 0, y: 0, width: 1060, height: 760),
                                              styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
        windows.append(window)
        window.isReleasedWhenClosed = false; window.isRestorable = false
        let shell = WorkspaceShell(window: window, model: model, previewEmpty: false)
        let host = shell.split
        let outer = host.splitView
        var panelColors: (background: NSColor, separator: NSColor)?
        func checkPanelColors(_ header: ToolHeaderView, in frame: NSView, bitmap: NSBitmapImageRep, caseName: String) {
            let rect = header.convert(header.bounds, to: frame)
            let bounds = frame.bounds
            let x = Int((rect.minX + 5 - bounds.minX) * CGFloat(bitmap.pixelsWide) / bounds.width)
            func color(_ offset: CGFloat) -> NSColor? {
                let fromTop = frame.isFlipped ? rect.maxY - bounds.minY - offset : bounds.maxY - rect.minY - offset
                let y = Int(fromTop * CGFloat(bitmap.pixelsHigh) / bounds.height)
                return bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB)
            }
            guard let background = color(rect.height / 2), let separator = color(0.5) else { fail("无法采集标题栏像素 \(caseName)") }
            require(background != separator && color(1.5) == background, "标题栏底线须为一行且紧贴背景 \(caseName) \(header.kind)")
            if let panelColors {
                require(panelColors.background == background && panelColors.separator == separator,
                        "各面板须绘制同色的背景和底线 \(caseName) \(header.kind) \(background) \(separator)")
            } else {
                panelColors = (background, separator)
            }
        }
        func capture(_ name: String, width: CGFloat, height: CGFloat = 760, mode: String, requestedSidebarWidth: CGFloat? = nil) {
            window.setContentSize(NSSize(width: width, height: height))
            for _ in 0..<5 { host.view.layoutSubtreeIfNeeded(); settle() }
            host.view.layoutSubtreeIfNeeded()
            guard let toolbar = window.toolbar, toolbar === shell.toolbar.toolbar else { fail("window toolbar must be the shell's: \(name)") }
            if let requestedSidebarWidth {
                if mode == "right" {
                    outer.setPosition(outer.bounds.width - requestedSidebarWidth - outer.dividerThickness, ofDividerAt: 1)
                } else {
                    outer.setPosition(requestedSidebarWidth, ofDividerAt: 0)
                }
                for _ in 0..<5 { host.view.layoutSubtreeIfNeeded(); settle() }
            }
            let nativeFrame = window.contentView!.superview!
            for _ in 0..<5 { nativeFrame.layoutSubtreeIfNeeded(); settle() }
            let sidebarView = host.sidebarItem.viewController.view
            require(sidebarView.identifier?.rawValue == "conversation-sidebar-column", "sidebar column must carry its identifier")
            require(host.sidebarItem.isCollapsed == (mode == "hidden" || mode == "right"), "sidebar collapse must follow the tools: \(name)")
            let sidebarRect = host.sidebarItem.isCollapsed ? NSRect.zero : sidebarView.convert(sidebarView.bounds, to: nativeFrame)
            if mode == "shared" {
                let hovered = descendants(sidebarView).compactMap { $0 as? SessionListRowCell }.first { $0.rowID?.conversation == "sample-1" }
                hovered?.setHovered(true)
                nativeFrame.layoutSubtreeIfNeeded()
            }
            guard let drawing = nativeFrame.bitmapImageRepForCachingDisplay(in: nativeFrame.bounds) else { fail("native window capture unavailable") }
            nativeFrame.cacheDisplay(in: nativeFrame.bounds, to: drawing)
            try! drawing.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(name + ".png"))
            if journey {
                require(!toolbar.items.contains { $0.itemIdentifier == ConversationToolbar.Item.split.identifier && !$0.isHidden },
                        "默认工具栏不应展示拆分")
                require(host.inspectorItem.isCollapsed == !model.tools.isOpen(.outline), "大纲开关与面板状态不符：\(name)")
                safe()
                return
            }
            let hierarchy = descendants(nativeFrame).map { view in
                "\(String(describing: type(of: view))) id=\(view.identifier?.rawValue ?? "") frame=\(NSStringFromRect(view.convert(view.bounds, to: nativeFrame)))"
            }.joined(separator: "\n")
            try! hierarchy.write(to: directory.appendingPathComponent(name + "-native.txt"), atomically: true, encoding: .utf8)
            for tabScroll in descendants(nativeFrame).compactMap({ $0 as? TabScrollView }) {
                require(!tabScroll.hasHorizontalScroller && !tabScroll.hasVerticalScroller, "tab bar scroll view must disable system scrollers: \(name)")
                require(descendants(tabScroll).compactMap { $0 as? NSScroller }.allSatisfy { $0.isHidden || $0.frame.isEmpty },
                        "tab bar must not show any NSScroller: \(name)")
                require(abs(tabScroll.contentSize.height - tabScroll.frame.height) < 0.5,
                        "tab bar clip height must match scroll view height: \(name)")
            }
            var checkHideList: (() -> Void)?
            let items = toolbar.items
            let separators = items.enumerated().compactMap { index, item -> (Int, NSTrackingSeparatorToolbarItem)? in
                guard let separator = item as? NSTrackingSeparatorToolbarItem, separator.splitView === outer, separator.dividerIndex == 0 else { return nil }
                return (index, separator)
            }
            require(separators.count == 1, "must bind exactly one separator to the sidebar's divider: \(name)")
            let separator = separators[0]
            func indices(_ id: ConversationToolbar.Item) -> [Int] {
                items.indices.filter { items[$0].itemIdentifier == id.identifier && !items[$0].isHidden }
            }
            let back = indices(.back), forward = indices(.forward)
            require(indices(.split).isEmpty, "默认工具栏不应展示拆分")
            require(shell.toolbar.toolbarAllowedItemIdentifiers(toolbar).contains(ConversationToolbar.Item.split.identifier),
                    "自定义工具栏仍应允许用户加入拆分")
            for kind in [ConversationToolbar.Item.reload, .outline] {
                guard let button = items.first(where: { $0.itemIdentifier == kind.identifier })?.view as? ToolbarButtonView
                else { fail("工具栏缺少操作按钮") }
                let event = NSEvent.mouseEvent(with: .rightMouseDown, location: .zero, modifierFlags: [],
                    timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1)!
                let menu = button.menu(for: event)
                if kind == .reload {
                    require(menu?.items.map(\.title) == [L10n.text("刷新当前会话"), L10n.text("刷新设备状态")], "刷新菜单应提供会话与设备操作")
                } else {
                    require(menu?.items.filter { $0.state == .on }.count == 1, "大纲菜单须唯一标出当前停靠位置")
                }
            }
            let sidebarPart = items.prefix(separator.0).map(\.itemIdentifier)
            require(sidebarPart == [.toggleSidebar], "the sidebar part holds only the sidebar button: \(name), \(sidebarPart)")
            require(back.count == 1 && forward.count == 1, "navigation identities must resolve uniquely: \(name)")
            require(back[0] > separator.0 && forward[0] > separator.0, "navigation belongs to detail partition")
            if mode != "hidden" {
                let column = mode == "right" ? host.inspectorItem.viewController.view : sidebarView
                let ids = identifiers(column)
                require(ids.contains("conversation-list-filter") && ids.contains("conversation-list-new"),
                        "missing list filter or new action in its own column: \(name)")
                let fields = descendants(column).compactMap { $0 as? NSSearchField }.filter { !$0.isHiddenOrHasHiddenAncestor }
                require(fields.count == 1, "the list has exactly one search field: \(name)")
                let searchRect = fields[0].convert(fields[0].bounds, to: column)
                require(searchRect.width > 0 && searchRect.minX >= -1 && searchRect.maxX <= column.bounds.width + 1,
                        "search field must fit its column: \(name)")
                require(!descendants(column).contains { ($0 is NSSegmentedControl) && !$0.isHiddenOrHasHiddenAncestor },
                        "list header must use a single row: \(name)")
                if let requestedSidebarWidth {
                    require(abs(column.bounds.width - requestedSidebarWidth) <= 2, "actual column width \(column.bounds.width) in \(name)")
                }
                let controls = descendants(column).filter { !$0.isHiddenOrHasHiddenAncestor }
                let headers = controls.compactMap { $0 as? ToolHeaderView }
                let side: DockSide = mode == "right" ? .right : .left
                let expected = model.tools.tools(in: side)
                require(headers.count == expected.count && Set(headers.map(\.kind)) == Set(expected),
                        "each visible tool needs one shared header: \(name)")
                for header in headers {
                    let kind = header.kind
                    let children = descendants(header).filter { !$0.isHiddenOrHasHiddenAncestor }
                    guard let title = children.compactMap({ $0 as? NSTextField }).first,
                          let close = children.compactMap({ $0 as? NSButton }).first(where: { $0.identifier?.rawValue == "tool-hide-\(kind.rawValue)" })
                    else { fail("面板缺少标题或隐藏按钮 \(name) \(kind)") }
                    // A panel that follows a conversation also names it in a button beside the title.
                    let buttons = children.compactMap { $0 as? NSButton }
                        .filter { $0.identifier?.rawValue != "tool-subject-\(kind.rawValue)" }
                    var expectedIDs = ["tool-place-\(kind.rawValue)", "tool-hide-\(kind.rawValue)"]
                    if kind == .list { expectedIDs += ["conversation-list-filter", "conversation-list-new"] }
                    require(Set(buttons.compactMap { $0.identifier?.rawValue }) == Set(expectedIDs),
                            "panel actions must be in its shared header: \(name) \(kind)")
                    let frame = header.convert(header.bounds, to: column)
                    func alignment(inHeader view: NSView) -> NSRect {
                        header.convert(view.alignmentRect(forFrame: view.frame), from: view.superview)
                    }
                    let titleRect = alignment(inHeader: title)
                    let closeRect = alignment(inHeader: close)
                    require(header.isOpaque && frame.width == column.bounds.width
                            && abs(frame.height - PaneChrome.barHeight - PaneChrome.separatorHeight) < 0.5,
                            "shared panel header geometry: \(name) \(kind) \(frame)")
                    checkPanelColors(header, in: nativeFrame, bitmap: drawing, caseName: name)
                    require(title.stringValue == kind.title && title.textColor == .secondaryLabelColor && !title.visibleRect.isEmpty
                            && abs(titleRect.minX - 12) < 0.5 && abs(header.bounds.maxX - closeRect.maxX - 8) < 0.5,
                            "panel title and actions must use the common alignment: \(name) \(kind) \(titleRect) \(closeRect)")
                    let actionFrames = buttons.map { alignment(inHeader: $0) }.sorted { $0.minX < $1.minX }
                    for rect in actionFrames {
                        require(abs(rect.width - 20) < 0.5 && abs(rect.height - 20) < 0.5 && header.bounds.contains(rect),
                                "shared tool action outside header or wrong size: \(name), \(rect)")
                    }
                    for (first, next) in zip(actionFrames, actionFrames.dropFirst()) {
                        require(abs(next.minX - first.maxX - 4) < 0.5,
                                "panel actions must form one trailing group: \(name) \(kind) \(first) \(next)")
                    }
                    if kind == .list {
                        require(!fields[0].isDescendant(of: header) && !frame.intersects(searchRect)
                                && (column.isFlipped ? frame.maxY <= searchRect.minY : frame.minY >= searchRect.maxY),
                                "search must start in the list body below its header: \(name)")
                        if mode == "shared" && !dark && requestedSidebarWidth == 240 {
                            checkHideList = {
                                let initial = model.tools
                                close.performClick(nil)
                                require(!model.tools.isOpen(.list) && model.tools.isOpen(.outline), "hide must remove only the list from its shared dock")
                                model.tools = initial
                            }
                        }
                    }
                }
            }
            let rows = items.enumerated().map { index, item -> [String: Any] in
                let rect = item.view.map { $0.convert($0.bounds, to: nativeFrame) } ?? .zero
                return ["index": index, "itemID": item.itemIdentifier.rawValue, "hidden": item.isHidden, "actionIDs": item.view.map(identifiers)?.sorted() ?? [],
                        "frame": NSStringFromRect(rect), "outerSidebarSeparator": index == separator.0,
                        "visibleItem": toolbar.visibleItems?.contains(where: { $0 === item }) == true]
            }
            evidence.append(["case": name, "hostOS": ProcessInfo.processInfo.operatingSystemVersionString,
                             "width": width, "height": height, "mode": mode, "items": rows,
                             "sidebarFrame": NSStringFromRect(sidebarRect),
                             "visible": window.isVisible, "key": window.isKeyWindow, "main": window.isMainWindow])
            try! JSONSerialization.data(withJSONObject: evidence, options: [.prettyPrinted, .sortedKeys]).write(to: directory.appendingPathComponent("sidebar-toolbar-check.json"))
            checkHideList?()
            safe()
        }
        func checkSearch(in column: NSView) {
            guard let table = descendants(column).compactMap({ $0 as? SessionListTableView }).first,
                  let header = table.controller?.header else { fail("找不到停靠会话列表的搜索框") }
            WorkspaceWindows.shared.setKeyWindowForCheck(window)
            defer {
                WorkspaceWindows.shared.setKeyWindowForCheck(nil)
                model.listSearch = ""
            }
            require(window.makeFirstResponder(table), "会话列表应能接收焦点")
            model.find()
            guard let editor = header.search.currentEditor() as? NSTextView else { fail("会话列表的查找应聚焦正文顶部的搜索框") }
            let change = Notification(name: NSControl.textDidChangeNotification, object: header.search)
            editor.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: NSRange(location: 0, length: 0))
            header.controlTextDidChange(change)
            require(editor.hasMarkedText() && model.listSearch.isEmpty, "输入法组字时不能发起查询")
            editor.insertText("你", replacementRange: editor.markedRange())
            header.controlTextDidChange(change)
            require(model.listSearch == "你", "确认组字后应搜索已上屏的文字")
            model.focused.focusTranscript()
            require(window.firstResponder is TranscriptDocumentView, "应能将焦点从会话列表移回正文")
            model.find()
            require(model.focused.find.isShown, "焦点在正文时应查找会话内容")
            model.focused.find.isShown = false
        }
        let tone = dark ? "dark" : "light"
        capture("sidebar-solo-\(tone)-1060", width: 1060, mode: "solo")
        if journey {
            model.tools.collapse(.left)
            capture("sidebar-hidden-\(tone)", width: 1060, mode: "hidden")
            model.tools.showArea(.left)
            capture("sidebar-shown-\(tone)", width: 1060, mode: "solo")
            var layout = ToolWindowLayout()
            layout[.outline] = ToolWindowState(place: .docked(.right))
            model.tools = layout
            capture("sidebar-with-inspector-\(tone)", width: 1060, mode: "solo")
            model.split(.horizontal, opening: device.address(of: "sample-1"))
            capture("sidebar-with-inspector-and-split-\(tone)", width: 1200, mode: "solo")
            require(model.panes.count == 2, "拆分后应同时保留两个面板")
            window.contentViewController = nil
            for tab in model.allTabs { tab.close() }
            model.list.close()
            continue
        }
        if !dark { checkSearch(in: host.sidebarItem.viewController.view) }
        capture("sidebar-solo-\(tone)-720", width: 720, mode: "solo")
        capture("sidebar-solo-\(tone)-1440", width: 1440, mode: "solo")
        capture("sidebar-minimum-\(tone)-requested190", width: 1060, mode: "solo", requestedSidebarWidth: 190)
        for columnWidth: CGFloat in [240, 420] {
            capture("sidebar-solo-\(tone)-\(Int(columnWidth))", width: 1200, mode: "solo", requestedSidebarWidth: columnWidth)
        }
        model.tools.move(.agents, to: .docked(.left))
        capture("sidebar-agents-\(tone)-190", width: 1200, mode: "shared", requestedSidebarWidth: 190)
        var shared = ToolWindowLayout(); shared[.outline] = ToolWindowState(place: .docked(.left))
        model.tools = shared
        for columnWidth: CGFloat in [240, 420] {
            capture("sidebar-shared-\(tone)-\(Int(columnWidth))", width: 1200, mode: "shared", requestedSidebarWidth: columnWidth)
        }
        capture("sidebar-shared-\(tone)", width: 1060, mode: "shared")
        model.tools = ToolWindowLayout()
        capture("sidebar-restored-\(tone)", width: 1060, mode: "solo")
        model.tools.collapse(.left)
        capture("sidebar-hidden-\(tone)", width: 1060, mode: "hidden")
        model.tools.showArea(.left)
        capture("sidebar-shown-\(tone)", width: 1060, mode: "solo")
        host.toggleSidebar(nil)
        for _ in 0..<10 { host.view.layoutSubtreeIfNeeded(); settle() }
        require(model.tools.tools(in: .left).isEmpty, "Hide Sidebar must collapse the left area")
        host.toggleSidebar(nil)
        for _ in 0..<10 { host.view.layoutSubtreeIfNeeded(); settle() }
        require(model.tools.tools(in: .left) == [.list], "Show Sidebar must bring the list back")
        var right = ToolWindowLayout(); right[.list].place = .docked(.right)
        model.tools = right
        for columnWidth: CGFloat in [240, 420] {
            capture("sidebar-right-\(tone)-\(Int(columnWidth))", width: 1200, mode: "right", requestedSidebarWidth: columnWidth)
        }
        capture("sidebar-right-\(tone)", width: 1060, mode: "right")
        if !dark { checkSearch(in: host.inspectorItem.viewController.view) }
        require(!host.inspectorItem.isCollapsed, "the right area must open the inspector")
        model.tools = ToolWindowLayout()
        capture("sidebar-return-left-\(tone)", width: 1060, mode: "solo")
        var inspector = ToolWindowLayout()
        inspector[.outline] = ToolWindowState(place: .docked(.right))
        model.tools = inspector
        capture("sidebar-with-inspector-\(tone)", width: 1060, mode: "solo")
        model.split(.horizontal)
        capture("sidebar-with-inspector-and-split-\(tone)", width: 1200, mode: "solo")
        model.openInNewTab(model.application.address(of: "sample-1"))
        model.openInNewTab(model.application.address(of: "sample-2"))
        for _ in 0..<9 { model.openInNewTab() }
        capture("shell-tabs-overflow-\(tone)", width: 960, mode: "solo")
        let overflowStrips = descendants(window.contentView!.superview!).compactMap { ($0 as? TabScrollView)?.documentView }
        require(overflowStrips.contains { $0.frame.width > ($0.enclosingScrollView?.contentSize.width ?? 0) },
                "overflow shell must have a scrollable tab strip: \(tone)")
        var bottomDock = ToolWindowLayout()
        bottomDock[.outline] = ToolWindowState(place: .docked(.bottom))
        bottomDock[.agents] = ToolWindowState(place: .docked(.bottom))
        model.tools = bottomDock
        capture("shell-bottom-dock-\(tone)", width: 1060, mode: "solo")
        let native = window.contentView!.superview!
        guard let bottomSplit = descendants(native).compactMap({ $0 as? BottomSplitView }).first, bottomSplit.subviews.count == 2 else {
            fail("shell-bottom-dock must mount bottom area: \(tone)")
        }
        require(bottomSplit.subviews[1].frame.height >= 100 && native.bounds.contains(bottomSplit.subviews[1].convert(bottomSplit.subviews[1].bounds, to: native)),
                "bottom area frame must stay inside window: \(tone)")
        var narrowEdge = bottomDock
        narrowEdge[.outline] = ToolWindowState(place: .docked(.right))
        model.tools = narrowEdge
        capture("shell-narrow-edge-\(tone)", width: 640, height: 480, mode: "solo")
        let footers = descendants(native).compactMap { $0 as? ComposerFooterView }.filter { !$0.isHiddenOrHasHiddenAncestor }
        require(footers.count == 2, "both narrow panes must expose their execution controls: \(tone)")
        require(footers.contains { composerCheckButton(in: $0, id: "composer-execution-location") != nil },
                "a new draft must expose its project picker: \(tone)")
        for footer in footers {
            let hasProject = composerCheckButton(in: footer, id: "composer-execution-location") != nil
            let targets = hasProject ? ["composer-execution-location", "composer-agent-model"] : ["composer-agent-model"]
            for id in targets {
                guard let button = composerCheckButton(in: footer, id: id), let row = button.superview,
                      let action = button.action else { fail("missing narrow-pane execution control \(id): \(tone)") }
                // Native symbol buttons can draw outside their alignment rect. Measure the part of
                // the control that's both visible and inside the footer, independent of that padding.
                let aligned = row.convert(button.alignmentRect(forFrame: button.frame), to: footer)
                let visible = button.convert(button.bounds.intersection(button.visibleRect), to: footer)
                let target = visible.intersection(footer.bounds)
                let geometry = "\(id) (\(tone)): frame=\(button.convert(button.bounds, to: footer)), alignment=\(aligned), target=\(target), footer=\(footer.bounds)"
                require(footer.bounds.insetBy(dx: -1, dy: -1).contains(aligned) && target.width >= 20 && target.height >= 18,
                        "narrow-pane control does not fit: \(geometry)")
                // NSView.hitTest takes a point in its superview's coordinates.
                let point = footer.convert(NSPoint(x: target.midX, y: target.midY), to: footer.superview)
                let hit = footer.hitTest(point)
                require(hit === button || hit?.isDescendant(of: button) == true,
                        "wrong hit for \(geometry), point in parent=\(point), hit=\(String(describing: hit))")
                require(button.isEnabled && NSApp.sendAction(action, to: button.target, from: button),
                        "narrow-pane control \(id) did not dispatch its action: \(tone)")
            }
        }
        guard let detail = descendants(native).first(where: { $0.identifier?.rawValue == "conversation-empty-detail" }),
              let placeholder = detail.superview?.superview else { fail("missing new conversation hint: \(tone)") }
        let detailRect = detail.convert(detail.bounds, to: placeholder)
        require(!detail.isHiddenOrHasHiddenAncestor && detailRect.height >= 14 && placeholder.bounds.contains(detailRect),
                "new conversation hint must fit without clipping: \(detailRect) in \(placeholder.bounds) (\(tone))")
        for composerText in descendants(native).compactMap({ $0 as? ComposerTextView }) {
            guard let editorScroll = composerText.enclosingScrollView else { continue }
            var ancestor: NSView? = editorScroll.superview
            while let current = ancestor, !(current.superview is PaneSplitView || current.superview is PaneGridView) {
                ancestor = current.superview
            }
            if let paneHost = ancestor {
                let rect = editorScroll.convert(editorScroll.bounds, to: paneHost)
                require(rect.minX >= -1 && rect.maxX <= paneHost.bounds.width + 1,
                        "narrow pane composer must stay inside its own pane: \(rect) in \(paneHost.bounds) (\(tone))")
            }
        }
        window.contentViewController = nil
        for tab in model.allTabs { tab.close() }
        model.list.close()
    }
    if journey {
        UserDefaults.standard.setVolatileDomain(preferences, forName: UserDefaults.argumentDomain)
        safe()
        print("PASS workspace screenshots: five states in both appearances")
        exit(0)
    }
    do {
        let device = DeviceStore.preview()
        let model = ConversationWindowModel(application: device, kind: .workspace)
        var tools = ToolWindowLayout()
        tools[.outline] = ToolWindowState(place: .docked(.right))
        tools.leftWidth = 310
        tools.rightWidth = 280
        model.tools = tools
        let window = SidebarToolbarCheckWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 760),
                                              styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
        windows.append(window)
        window.isReleasedWhenClosed = false; window.isRestorable = false
        let shell = WorkspaceShell(window: window, model: model, previewEmpty: false)
        window.setContentSize(NSSize(width: 1200, height: 760))
        for _ in 0..<8 { shell.split.view.layoutSubtreeIfNeeded(); settle() }
        let left = shell.split.sidebarItem.viewController.view.frame.width
        let right = shell.split.inspectorItem.viewController.view.frame.width
        require(abs(left - 310) < 2 && abs(right - 280) < 2, "saved widths must be restored: \(left), \(right)")
        window.setContentSize(NSSize(width: 1000, height: 760))
        for _ in 0..<5 { shell.split.view.layoutSubtreeIfNeeded(); settle() }
        require(abs(shell.split.sidebarItem.viewController.view.frame.width - 310) < 2, "the sidebar keeps its width as the window narrows")
        window.contentViewController = nil
        model.list.close(); model.focused.store.close()
    }
    UserDefaults.standard.setVolatileDomain(preferences, forName: UserDefaults.argumentDomain)
    safe()
    print("PASS sidebar toolbar: \(evidence.count) production layouts in the AppKit shell, the sidebar part holds only its button and the list keeps its own actions, collapse follows tools and Show/Hide Sidebar, saved widths restored; no presentation or activation")
    exit(0)
}
#endif
