#if VELUNE_DEV_CHECKS
import AppKit
import Combine

@MainActor func workspaceNavigationChecks(home: URL) {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    workspaceKeyboardPaneFocusChecks()
    actionFeedbackButtonChecks()
    let paneBounds = NSRect(x: 0, y: 0, width: 400, height: 400)
    func dropZone(_ x: CGFloat, _ y: CGFloat, from previous: PaneDropZone?) -> PaneDropZone {
        TabDrop.zone(at: NSPoint(x: x, y: y), in: paneBounds, previous: previous)
    }
    precondition(dropZone(99, 200, from: nil) == .edge(.leading)
                 && dropZone(102, 200, from: .edge(.leading)) == .edge(.leading)
                 && dropZone(108, 200, from: .edge(.leading)) == .center
                 && dropZone(98, 200, from: .center) == .center
                 && dropZone(90, 200, from: .center) == .edge(.leading),
                 "拆分边界内的小幅抖动不应来回改变落点")
    precondition(dropZone(32, 370, from: .edge(.leading)) == .edge(.leading)
                 && dropZone(42, 370, from: .edge(.leading)) == .edge(.top),
                 "角落保留原拆分方向，明确移向另一侧后切换")
    let device = DeviceStore.preview()
    do {
        let model = ConversationWindowModel(application: device, kind: .workspace)
        model.start(.open(WindowSeed(conversationID: "sample-0")))
        let grid = PaneGridView(window: model, previewEmpty: false)
        let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800), styleMask: [.titled], backing: .buffered, defer: true)
        host.contentView = grid
        func apply() { grid.apply(model.layout, groups: Set(model.panes.keys)); grid.layoutSubtreeIfNeeded() }
        apply()
        let first = model.focusedPaneID
        guard let firstView = grid.paneView(first) else { fatalError("缺少第一组的面板视图") }
        model.split(.horizontal)
        apply()
        let second = model.focusedPaneID
        precondition(grid.paneView(first) === firstView && firstView.window === host, "拆分不重建已有组的面板视图")
        model.split(.vertical)
        apply()
        guard let secondView = grid.paneView(second) else { fatalError("缺少第二组的面板视图") }
        model.closePane(first)
        apply()
        precondition(grid.paneView(second) === secondView && secondView.window === host && grid.paneView(first) == nil && firstView.superview == nil,
                     "关闭一组只移走它自己的视图")
        model.resize(at: [], fractions: [3, 1])
        apply()
        guard let root = grid.subviews.first as? PaneSplitView, root.subviews.count == 2 else { fatalError("网格根应为两项的分栏") }
        let heights = root.subviews.map(\.frame.height)
        precondition(!root.isVertical && abs(heights[0] / (heights[0] + heights[1]) - 0.75) < 0.01, "分栏按布局比例排布：\(heights)")
        precondition(grid.paneView(second) === secondView, "调整比例不重建面板视图")
        host.contentView = nil
        for tab in model.allTabs { tab.close() }
        model.list.close()
        note("PASS pane grid: group views survive splits and closes, closed groups leave, shares follow the layout")
    }
    do {
        var tools = ToolWindowLayout()
        precondition(tools.isOpen(.left) && !tools.isOpen(.right) && !tools.isOpen(.bottom), "默认只有左区打开")
        tools.hide(.list)
        precondition(!tools.isOpen(.left) && tools[.list].shown && tools[.list].place == .docked(.left), "隐藏区内最后一个工具即收起该区，工具留在区内")
        tools.toggleArea(.left)
        precondition(tools.tools(in: .left) == [.list], "重开该区带回它的工具")
        tools.move(.outline, to: .docked(.left))
        tools.hide(.outline)
        precondition(tools.tools(in: .left) == [.list] && tools.isOpen(.left), "区内还有其他工具时只移走被隐藏的那个")
        tools.move(.list, to: .docked(.right))
        precondition(!tools.isOpen(.left) && tools.tools(in: .right) == [.list], "工具移走后空出的区收起")
        tools.toggleArea(.left)
        precondition(tools.tools(in: .left) == [.outline], "重开空出的区带回留在那里的工具")
        note("PASS dock visibility: an open area always shows a tool, hiding its last tool or moving it away closes the area")
    }
    do {
        let model = ConversationWindowModel(application: device, kind: .workspace)
        model.start(.open(WindowSeed(conversationID: "sample-0")))
        let controller = EditorColumnViewController(window: model, previewEmpty: false)
        let column = controller.view as! EditorColumnView
        let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800), styleMask: [.titled], backing: .buffered, defer: true)
        host.contentViewController = controller
        host.setContentSize(NSSize(width: 1200, height: 800))
        func apply() {
            column.grid.apply(model.layout, groups: Set(model.panes.keys))
            column.apply(bottom: !model.tools.tools(in: .bottom).isEmpty, height: model.tools.bottomHeight, minimum: 100)
            column.layoutSubtreeIfNeeded()
        }
        apply()
        guard let pane = column.grid.paneView(model.focusedPaneID) else { fatalError("缺少面板视图") }
        precondition(column.bottomArea == nil, "默认没有底区")
        model.tools.bottomHeight = 240
        model.tools.move(.outline, to: .docked(.bottom))
        apply()
        guard let bottom = column.bottomArea else { fatalError("底区应打开") }
        precondition(abs(bottom.frame.height - 240) < 1 && column.grid.paneView(model.focusedPaneID) === pane && pane.window === host,
                     "底区按保存的高度打开，面板视图不变：\(bottom.frame.height)")
        host.setContentSize(NSSize(width: 1200, height: 600))
        column.layoutSubtreeIfNeeded()
        precondition(abs(bottom.frame.height - 240) < 1, "窗口变矮时底区保持高度，面板让出空间：\(bottom.frame.height)")
        model.tools.move(.backgroundTasks, to: .docked(.bottom))
        apply()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        column.layoutSubtreeIfNeeded()
        let tools = controller.bottom
        guard let split = tools.splitView, split.subviews.count == 2, split.isVertical else { fatalError("底区两个工具应并排于原生分栏") }
        let outline = split.subviews[0]
        model.tools.move(.agents, to: .docked(.bottom))
        apply()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        precondition(tools.splitView?.subviews.count == 3 && tools.splitView?.subviews.first === outline, "加入工具不重建已在的工具视图")
        model.tools.hide(.outline); model.tools.hide(.agents); model.tools.hide(.backgroundTasks)
        apply()
        precondition(column.bottomArea == nil && column.grid.paneView(model.focusedPaneID) === pane, "底区收起后面板视图不变")
        host.contentView = nil
        for tab in model.allTabs { tab.close() }
        model.list.close()
        note("PASS editor column: bottom area beside the same panes, keeps its height, tools keep their views")
    }

    let window = ConversationWindowModel(application: device, kind: .workspace)
    window.start(.open(WindowSeed(conversationID: "sample-0")))
    let first = window.focused.id
    let originalTab = window.focused
    let ordinaryDraft = window.composer(for: originalTab)
    ordinaryDraft.fillIfEmpty("保留普通输入", attachments: [])
    guard let quickOpen = window.paletteItems(.conversations).first(where: { $0.id == "sample-1" }) else { fatalError("缺少合成会话候选") }
    quickOpen.run(false)
    precondition(window.tabCount == 2 && originalTab.store.loadedConversationID == "sample-0"
                 && ordinaryDraft.submission == "保留普通输入" && window.focused.store.device === device,
                 "快速打开默认新Tab并保留来源及输入和执行设备")
    quickOpen.run(true)
    precondition(window.tabCount == 2, "修饰键确认已有目标也复用同设备Tab")
    let middle = window.focused.id
    window.openInNewTab(window.application.address(of: "sample-2"))
    let last = window.focused.id
    window.selectTab(at: 1)
    precondition(window.focused.id == first, "序号从当前组左侧开始")
    window.selectTab(at: 9)
    precondition(window.focused.id == first, "不存在的序号不改选择")
    window.perform(.selectTab3)
    precondition(window.focused.id == last, "命令定位组内第3个标签")
    precondition(!window.canPerform(.selectTab9))
    window.openInNewTab(device.address(of: "sample-0"))
    precondition(window.tabCount == 3 && window.focused.id == first, "已打开目标复用标签")
    note("PASS indexed tab commands: left-to-right, missing slot no-op, open target reused")
    window.selectTab(first)
    window.closeTab(middle)
    window.selectTab(last)
    window.reopenClosedTab()
    precondition(window.focusedPane.tabs.map(\.id) == [first, middle, last], "关闭恢复应放回原索引并保留标签身份")
    precondition(window.focused.id == middle && window.focused.store.loadedConversationID == "sample-1")
    window.split(.vertical)
    let splitPane = window.focusedPaneID
    let blank = window.focused.id
    let splitLayout = window.layout
    window.selectTab(at: 1)
    precondition(window.focused.id == blank, "序号只作用于当前组")
    window.focusNeighbour(forward: false)
    precondition(window.focusedPaneID != splitPane, "上一个组切换聚焦")
    window.focusNeighbour(forward: true)
    precondition(window.focusedPaneID == splitPane, "下一个组恢复聚焦")
    window.closeTab(blank)
    precondition(!window.isSplit)
    window.reopenClosedTab()
    precondition(window.layout == splitLayout && window.focusedPaneID == splitPane && window.focused.id == blank,
                 "恢复最后一个组内标签时恢复组的位置和空标签身份")
    note("PASS closed tab recovery: original index, stable identity, removed split group")

    let lone = ConversationWindowModel(application: device, kind: .workspace)
    lone.start(.open(WindowSeed(conversationID: "sample-0")))
    final class CloseWindow: NSWindow {
        var closeCount = 0
        override func close() { closeCount += 1 }
    }
    let native = CloseWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 400), styleMask: [.titled], backing: .buffered, defer: false)
    native.isReleasedWhenClosed = false
    let anchor = PaneGridView(window: lone, previewEmpty: false)
    native.contentView = anchor
    lone.closeTab(lone.focused.id)
    precondition(native.closeCount == 0 && lone.tabCount == 1 && lone.focused.isBlank,
                 "关闭最后文档应留一个空白标签")
    lone.closeTab(lone.focused.id)
    precondition(native.closeCount == 1, "关闭最后空白标签才关闭窗口")
    note("PASS final tab: document → blank → window close")

    let handle = TabItemView(tab: lone.focused, bar: nil, model: lone)
    handle.frame = NSRect(x: 0, y: 0, width: 110, height: 28)
    anchor.addSubview(handle)
    handle.toolTip = "一个超出标签宽度的完整会话标题"
    let external = NSTrackingArea(rect: handle.bounds, options: [.mouseEnteredAndExited, .activeAlways], owner: native)
    handle.addTrackingArea(external)
    handle.updateTrackingAreas()
    handle.updateTrackingAreas()
    precondition(handle.trackingAreas.contains { $0 === external }, "更新 hover 不删除系统 tooltip 等其他 owner 的 tracking area")
    precondition(handle.trackingAreas.contains { $0 !== external && ($0.owner as AnyObject?) !== handle },
                 "原生 tooltip manager 的 tracking area 必须保留")
    precondition(handle.toolTip == "一个超出标签宽度的完整会话标题")
    note("PASS tab tooltip: full title and foreign tracking survive hover updates")

    do {
        let model = ConversationWindowModel(application: device, kind: .workspace)
        model.start(.open(WindowSeed(conversationID: "sample-0")))
        model.openInNewTab(model.application.address(of: "sample-1"))
        model.openInNewTab(model.application.address(of: "sample-2"))
        model.insertTab(ArtifactTab(document: .mermaid(source: "flowchart LR; A-->B", conversationID: nil, sourceID: "tabbar-check")))
        for _ in 0..<8 { model.openInNewTab() }
        let bar = TabBarView(window: model, pane: model.focusedPane)
        let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 420, height: 28), styleMask: [.titled], backing: .buffered, defer: true)
        host.isReleasedWhenClosed = false
        host.contentView = bar
        @MainActor func settleBar() {
            bar.update()
            bar.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.08))
            bar.layoutSubtreeIfNeeded()
        }
        settleBar()
        func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
        guard let scroll = bar.subviews.compactMap({ $0 as? TabScrollView }).first, let strip = scroll.documentView else { NativeCheck.fail("标签栏缺少滚动视图") }
        NativeCheck.require(!scroll.hasHorizontalScroller && !scroll.hasVerticalScroller, "标签栏不得启用系统滚动条")
        NativeCheck.require(descendants(bar).compactMap { $0 as? NSScroller }.allSatisfy { $0.isHidden || $0.frame.isEmpty },
                     "标签栏不得绘制可见 NSScroller（避免常驻滚动条遮挡标签标题）")
        NativeCheck.require(abs(scroll.contentSize.height - bar.bounds.height) < 0.5 && abs(strip.frame.height - bar.bounds.height) < 0.5,
                     "滚动区与标签带高度必须占满整个标签栏")
        let items = strip.subviews.compactMap { $0 as? TabItemView }
        NativeCheck.require(items.count == 12 && strip.frame.width > scroll.contentSize.width, "超出栏宽的标签可滚动：\(strip.frame.width) / \(scroll.contentSize.width)")
        NativeCheck.require(items.allSatisfy { $0.frame.width >= TabBarView.minimumTabWidth && $0.frame.width <= TabBarView.maximumTabWidth }, "标签宽度在上下限之内")
        guard let shown = items.first(where: { $0.tab.id == model.focusedPane.selectedID }) else { NativeCheck.fail("缺少显示中的标签") }
        NativeCheck.require(scroll.contentView.bounds.contains(NSRect(x: shown.frame.minX, y: 0, width: shown.frame.width, height: 1)), "显示中的标签滚入可见范围")
        let overflow = bar.overflowMenu()
        NativeCheck.require(overflow.items.count == items.count && overflow.items.filter { $0.state == .on }.count == 1)
        let command = overflow.items[1]
        let selectTab = NativeCheck.unwrap(command.action, "标签栏溢出菜单缺少选择操作")
        NativeCheck.require(NSApp.sendAction(selectTab, to: command.target, from: command))
        NativeCheck.require(model.focused.id == model.focusedPane.tabs[1].id, "溢出菜单必须激活同面板中的标签")
        model.selectTab(shown.tab.id)
        settleBar()
        for item in items where item.frame.width < TabBarView.maximumTabWidth {
            let title = (item.tab.title as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: 11 * AppearancePreferences.shared.values.uiScale)]).width
            NativeCheck.require(item.frame.width - 2 * TabItemView.titleInset >= title, "未达上限的标签标题完整：\(item.tab.title)")
        }

        guard let leadingFade = bar.subviews.first(where: { $0.identifier?.rawValue == "tab-bar-leading-fade" }),
              let trailingFade = bar.subviews.first(where: { $0.identifier?.rawValue == "tab-bar-trailing-fade" }) else {
            NativeCheck.fail("标签栏缺少溢出渐变提示视图")
        }
        scroll.scrollHorizontally(by: -10_000)
        settleBar()
        NativeCheck.require(scroll.contentView.bounds.origin.x <= 0.5 && leadingFade.isHidden && !trailingFade.isHidden, "滚到最左端时只显示右侧溢出渐变")
        let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: 0, wheel2: -120, wheel3: 0)!
        scroll.scrollWheel(with: NSEvent(cgEvent: wheel)!)
        settleBar()
        NativeCheck.require(scroll.contentView.bounds.minX > 0, "隐藏系统滚动条时，横向滚动事件仍须移动标签带")
        NativeCheck.require(!leadingFade.isHidden && !trailingFade.isHidden, "滚到中间时两侧均显示溢出渐变")
        scroll.scrollHorizontally(by: 10_000)
        settleBar()
        NativeCheck.require(!leadingFade.isHidden && trailingFade.isHidden, "滚到最右端时只显示左侧溢出渐变")

        @MainActor func captureBar(_ name: String) {
            settleBar()
            bar.displayIfNeeded()
            guard let bitmap = bar.bitmapImageRepForCachingDisplay(in: bar.bounds) else { NativeCheck.fail("无法绘制标签栏：\(name)") }
            bar.cacheDisplay(in: bar.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent(name + ".png"))
        }

        let savedAppearance = NSApp.appearance
        let savedPreferences = AppearancePreferences.shared.values
        scroll.scrollHorizontally(by: -120)
        NSApp.appearance = NSAppearance(named: .aqua)
        host.appearance = NSApp.appearance
        captureBar("tabbar-overflow-light")
        NSApp.appearance = NSAppearance(named: .darkAqua)
        host.appearance = NSApp.appearance
        captureBar("tabbar-overflow-dark")
        NSApp.appearance = NSAppearance(named: .aqua)
        host.appearance = NSApp.appearance
        var zoomed = savedPreferences
        zoomed.zoomPercent = 150
        AppearancePreferences.shared.values = zoomed
        host.setContentSize(NSSize(width: 420, height: PaneChrome.barHeight(for: zoomed)))
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        captureBar("tabbar-overflow-zoom150")
        AppearancePreferences.shared.values = savedPreferences
        NSApp.appearance = savedAppearance
        host.appearance = nil
        host.setContentSize(NSSize(width: 420, height: 28))
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        settleBar()

        scroll.scrollHorizontally(by: 10_000)
        settleBar()
        for tab in model.focusedPane.tabs.suffix(8) { model.closeTab(tab.id) }
        settleBar()
        NativeCheck.require(scroll.contentView.bounds.maxX <= strip.frame.width + 0.5,
                     "关闭尾部标签后滚动位置应贴合末尾，不得留出空白：\(scroll.contentView.bounds.maxX) vs \(strip.frame.width)")

        scroll.scrollHorizontally(by: -10_000)
        settleBar()
        let sourceTab = model.focusedPane.tabs[0]
        let sourceItem = strip.subviews.compactMap { $0 as? TabItemView }.first { $0.tab === sourceTab }!
        let from = sourceItem.convert(NSPoint(x: sourceItem.bounds.midX, y: sourceItem.bounds.midY), to: nil)
        let to = NSPoint(x: from.x + sourceItem.bounds.width, y: from.y)
        func pointer(_ type: NSEvent.EventType, at point: NSPoint) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: point, modifierFlags: [], timestamp: 0,
                               windowNumber: host.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1)!
        }
        func passesConversationMenu(_ menu: NSMenu?) -> Bool {
            let root = menu?.items.filter { !$0.isSeparatorItem } ?? []
            let placement = root.first { $0.title == "打开方式" }?.submenu
            return ["置顶", "重命名…", "归档", "关闭标签页", "关闭其他标签页…"].allSatisfy { title in root.contains { $0.title == title } }
                && !root.contains { $0.title == "布局" }
                && placement?.items.contains { $0.title == "移到右侧拆分" } == true
        }
        let baseline = NSMenu.workspace()
        EditorTabMenu.populate(baseline, window: model, tabID: sourceTab.id)
        NativeCheck.require(!passesConversationMenu(baseline), "原标签菜单必须被本回归拒绝")
        note("RED pre-change tab controls: " + baseline.items.filter { !$0.isSeparatorItem }.map(\.title).joined(separator: " | "))
        let previousFocus = model.focusedEditor
        let previousResponder = host.firstResponder
        let previousOffset = scroll.contentView.bounds.origin
        let previousCount = model.tabCount
        captureBar("conversation-menu-before-opening")
        let menu = sourceItem.menu(for: pointer(.rightMouseDown, at: from))
        NativeCheck.require(passesConversationMenu(menu), "标签菜单应在一级提供置顶、重命名、归档和关闭，拆分进入二级")
        let root = menu!.items.filter { !$0.isSeparatorItem }
        for item in root {
            note("MENU " + item.title + (item.submenu.map { " → " + $0.items.map(\.title).joined(separator: " | ") } ?? ""))
        }
        let confirm = root.first { $0.title == "关闭其他标签页…" }!
        NativeCheck.require(NSApp.sendAction(confirm.action!, to: confirm.target, from: confirm))
        NativeCheck.require(model.focusedEditor === previousFocus && host.firstResponder === previousResponder
                     && scroll.contentView.bounds.origin == previousOffset && model.tabCount == previousCount,
                     "右击后台标签和未确认的关闭不改变焦点、滚动、标签或已打开草稿")
        captureBar("conversation-menu-after-unconfirmed-close")
        let attachment = strip.subviews.compactMap { $0 as? TabItemView }.first { $0.tab is ArtifactTab }!
        let attachmentMenu = attachment.menu(for: pointer(.rightMouseDown, at: from))
        NativeCheck.require(attachmentMenu?.items.contains { $0.title == "布局" } == true, "附件标签仍使用自身布局菜单")
        note("GREEN native right click: everyday actions at the root, secondary placement, no unconfirmed close, artifact control retained")
        let newButton = bar.subviews.compactMap { $0 as? NewTabButtonView }.first!
        let plus = newButton.convert(NSPoint(x: newButton.bounds.midX, y: newButton.bounds.midY), to: nil)
        let initialCount = model.tabCount
        NativeCheck.require(newButton.bounds.contains(newButton.convert(plus, from: nil))
                     && !newButton.bounds.contains(newButton.convert(from, from: nil)), "须分别命中加号和按钮外的标签")
        newButton.mouseUp(with: pointer(.leftMouseUp, at: plus))
        newButton.mouseDown(with: pointer(.leftMouseDown, at: plus))
        newButton.mouseDragged(with: pointer(.leftMouseDragged, at: from))
        newButton.mouseUp(with: pointer(.leftMouseUp, at: from))
        NativeCheck.require(model.tabCount == initialCount, "新建标签须在同一按钮按下并松开")
        let close = sourceItem.convert(NSPoint(x: sourceItem.closeRect.midX, y: sourceItem.closeRect.midY), to: nil)
        sourceItem.hovering = true
        sourceItem.mouseDown(with: pointer(.leftMouseDown, at: close))
        NativeCheck.require(sourceItem.pressedClose)
        sourceItem.mouseDragged(with: pointer(.leftMouseDragged, at: from))
        sourceItem.mouseUp(with: pointer(.leftMouseUp, at: from))
        NativeCheck.require(model.tabCount == initialCount && !sourceItem.pressedClose, "移出关闭区域后松开应取消关闭")
        sourceItem.mouseDown(with: pointer(.leftMouseDown, at: from))
        sourceItem.mouseDragged(with: pointer(.leftMouseDragged, at: to))
        NativeCheck.require(sourceItem.sliding)
        sourceItem.cancelSlide()
        sourceItem.mouseUp(with: pointer(.leftMouseUp, at: to))
        settleBar()
        NativeCheck.require(!sourceItem.sliding && model.focusedPane.tabs.first === sourceTab, "取消重排后松开不能提交移动")
        sourceItem.mouseDown(with: pointer(.leftMouseDown, at: from))
        sourceItem.mouseDragged(with: pointer(.leftMouseDragged, at: to))
        sourceItem.mouseUp(with: pointer(.leftMouseUp, at: to))
        settleBar()
        NativeCheck.require(model.focusedPane.tabs[1] === sourceTab && model.focusedEditor === sourceTab,
                     "栏内拖动须重排原标签并保留选择")
        newButton.mouseDown(with: pointer(.leftMouseDown, at: plus))
        newButton.mouseUp(with: pointer(.leftMouseUp, at: plus))
        NativeCheck.require(model.tabCount == initialCount + 1 && model.focused.isBlank && !host.isKeyWindow && !host.isVisible,
                     "完整点击加号应只新建一个空标签，检查窗口保持后台")
        note("PASS tab bar pointer handlers: new/close hit targets, cancellation and in-strip reorder preserve selection")

        for _ in 0..<8 { model.openInNewTab() }
        host.setContentSize(NSSize(width: 560, height: 28))
        settleBar()
        let lastTab = model.focusedPane.tabs.last!
        model.selectTab(lastTab.id)
        settleBar()
        host.setContentSize(NSSize(width: 300, height: 28))
        settleBar()
        guard let shownNarrow = strip.subviews.compactMap({ $0 as? TabItemView }).first(where: { $0.tab.id == lastTab.id }) else {
            NativeCheck.fail("变窄后缺少选中标签")
        }
        NativeCheck.require(scroll.contentView.bounds.intersects(shownNarrow.frame),
                     "窗口变窄后仍应保持当前选中标签可见")

        host.contentView = nil
        for tab in model.allTabs { tab.close() }
        model.list.close()
        note("PASS tab bar: no system scroller, edge fades track scroll, overflow scrolls & clamps on close/narrow, light/dark/150% renders captured")
    }

    let start = ProcessInfo.processInfo.systemUptime
    for _ in 0..<20 {
        window.open(device.address(of: "sample-0"))
        window.open(device.address(of: "sample-1"))
    }
    let elapsed = ProcessInfo.processInfo.systemUptime - start
    precondition(window.focused.store.loadedConversationID == "sample-1")
    note(String(format: "PASS existing-tab navigation: 40 synthetic switches in %.3f s", elapsed))

    let aggregated = AggregatedListModel(local: device, hub: nil)
    var successes: [(String, Set<String>)] = []
    let watch = aggregated.managedConversations.sink { successes.append(($0.deviceID, $0.conversations)) }
    device.manageConversations(source: "合成成功", ids: ["sample-0"], operation: { true }, apply: { _ in })
    let deadline = Date().addingTimeInterval(3)
    while successes.isEmpty && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    precondition(successes.count == 1 && successes[0].0 == "local" && successes[0].1 == ["sample-0"])
    let selected: Set<AggregatedRowID> = [
        .init(section: "local‖all", conversation: "sample-0"),
        .init(section: "local‖all", conversation: "sample-1"),
        .init(section: "peer:synthetic‖all", conversation: "sample-0"),
    ]
    let remaining = selected.filter { !$0.belongs(to: successes[0].0, conversations: successes[0].1) }
    precondition(remaining.count == 2, "完成整理只清除同设备受处理项，保留其他选择")
    withExtendedLifetime(watch) {}
    note("PASS organization completion: successful, device-qualified items clear independently")
    conversationManagementCancellationChecks()
    conversationManagementVisualChecks(home: home)
}

@MainActor private func workspaceKeyboardPaneFocusChecks() {
    func wait(_ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(3)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(condition(), "等待原生组输入焦点超时")
    }
    let local = DeviceStore.preview()
    let peer = DeviceStore.preview(peerID: "synthetic-keyboard-peer")
    let workspace = ConversationWindowModel(application: local, kind: .workspace)
    workspace.tools.move(.composer, to: .builtIn)
    workspace.start(.open(WindowSeed(conversationID: "sample-0")))
    let leftID = workspace.focusedPaneID, leftTab = workspace.focused
    workspace.split(.vertical)
    workspace.openInNewTab(peer.address(of: "sample-1"))
    let rightID = workspace.focusedPaneID, rightTab = workspace.focused
    let left = workspace.composer(for: leftTab), right = workspace.composer(for: rightTab)
    left.restoreSavedDraft(.init(text: "left draft", attachments: []))
    right.restoreSavedDraft(.init(text: "right draft", attachments: []))
    let native = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 900), styleMask: [.borderless], backing: .buffered, defer: false)
    native.isReleasedWhenClosed = false
    let host = SplitPaneContainerViewController(window: workspace, previewEmpty: false)
    native.contentViewController = host
    native.setContentSize(NSSize(width: 900, height: 900))
    host.view.layoutSubtreeIfNeeded()
    wait { left.textView?.window === native && right.textView?.window === native }
    guard let leftView = left.textView, let rightView = right.textView else { fatalError("合成双组原生输入框未挂载") }
    precondition(native.makeFirstResponder(rightView))
    workspace.focusNeighbour(forward: false)
    wait { native.firstResponder === leftView }
    precondition(workspace.focusedPaneID == leftID && native.firstResponder === leftView,
                 "上一个组必须同时转移AppKit输入焦点，不能只改变命令目标")
    leftView.setSelectedRange(NSRange(location: (leftView.string as NSString).length, length: 0))
    (native.firstResponder as! NSTextView).insertText(" typed-left", replacementRange: leftView.selectedRange())
    precondition(left.submission == "left draft typed-left" && right.submission == "right draft",
                 "切组后真实输入只改变目的设备会话的composer")
    workspace.focusNeighbour(forward: true)
    wait { native.firstResponder === rightView }
    precondition(workspace.focusedPaneID == rightID && native.firstResponder === rightView)
    rightView.setSelectedRange(NSRange(location: (rightView.string as NSString).length, length: 0))
    (native.firstResponder as! NSTextView).insertText(" typed-right", replacementRange: rightView.selectedRange())
    precondition(right.submission == "right draft typed-right" && left.submission == "left draft typed-left")
    workspace.focus(leftID)
    precondition(native.firstResponder === rightView, "鼠标驱动的组选择不能抢走所点控件的first responder")
    let rightHost = rightView.enclosingScrollView!
    host.view.layoutSubtreeIfNeeded()
    let visible = rightHost.visibleRect
    precondition(!visible.isEmpty, "右窗格输入框须可见，容器 \(host.view.bounds)，输入框 \(rightHost.frame)")
    let target = rightHost.convert(NSPoint(x: visible.midX, y: visible.midY), to: nil)
    func press(_ type: NSEvent.EventType, modifiers: NSEvent.ModifierFlags = []) -> NSEvent {
        NSEvent.mouseEvent(with: type, location: target, modifierFlags: modifiers,
                           timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: native.windowNumber,
                           context: nil, eventNumber: 1, clickCount: 1, pressure: 1)!
    }
    for event in [press(.rightMouseDown), press(.leftMouseDown, modifiers: .control), press(.otherMouseDown)] {
        precondition(workspace.handleMouseDown(event) === event)
        precondition(workspace.focusedPaneID == leftID && workspace.focused === leftTab,
                     "打开后台组的上下文菜单或中键关闭不能激活该组")
        precondition(workspace.composer(for: leftTab) === left && workspace.composer(for: rightTab) === right
                     && left.submission == "left draft typed-left" && right.submission == "right draft typed-right",
                     "非激活操作不能切换或覆盖输入状态")
    }
    let click = press(.leftMouseDown)
    precondition(click.hitContentView?.isDescendant(of: rightHost) == true,
                 "点击须落在可见的输入框内，位置 \(target)，命中 \(String(describing: click.hitContentView.map { type(of: $0) }))")
    _ = workspace.handleMouseDown(click)
    precondition(workspace.focusedPaneID == rightID, "同位置的普通左键仍聚焦目标组，避免检查仅因未命中而通过")
    workspace.focus(leftID)
    FileHandle.standardError.write(Data("PASS contextual pane press: right/control/middle preserve active tab and draft ownership; primary click still focuses target\n".utf8))
    let artifact = ArtifactTab(document: .mermaid(source: "flowchart LR; A-->B", conversationID: nil, sourceID: "keyboard-artifact"))
    workspace.insertTab(artifact)
    workspace.focus(rightID)
    workspace.focusNeighbour(forward: false)
    precondition(workspace.focusedEditor === artifact && native.firstResponder !== rightView,
                 "只读Artifact组不能继续把文字写到上一组的composer")
    native.contentViewController = nil
    FileHandle.standardError.write(Data("PASS keyboard pane focus: native first responder and inserted text follow destination; peer input remains independent; pointer focus unchanged; Artifact clears stale editor\n".utf8))
}

@MainActor private func conversationManagementVisualChecks(home: URL) {
    let local = DeviceStore.preview()
    let peer = DeviceStore.preview(peerID: "synthetic-queue-peer")
    let workspace = ConversationWindowModel(application: local, kind: .workspace)
    let aggregated = workspace.aggregated
    aggregated.updateDevices([
        .init(peerID: nil, store: local, name: "本机合成设备"),
        .init(peerID: "synthetic-queue-peer", store: peer, name: "远端合成设备"),
    ])
    let localStarted = DispatchSemaphore(value: 0), releaseLocal = DispatchSemaphore(value: 0)
    let peerStarted = DispatchSemaphore(value: 0), releasePeer = DispatchSemaphore(value: 0)
    local.manageConversations(source: "重命名会话", ids: ["running"], operation: {
        localStarted.signal(); _ = releaseLocal.wait(timeout: .now() + 8); return true
    }, apply: { _ in })
    peer.performOnQueue { peerStarted.signal(); _ = releasePeer.wait(timeout: .now() + 8) }
    precondition(localStarted.wait(timeout: .now() + 3) == .success)
    precondition(peerStarted.wait(timeout: .now() + 3) == .success)
    peer.manageConversations(source: "归档会话", ids: ["waiting"], operation: { () -> Bool in
        preconditionFailure("通过原生取消按钮取消的排队项不能执行")
    }, apply: { _ in })
    let activeID = local.directory.management[0].id, waitingID = peer.directory.management[0].id
    let size = NSSize(width: 900, height: 460)
    let native = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.titled, .fullSizeContentView],
                          backing: .buffered, defer: true)
    native.isReleasedWhenClosed = false
    let shell = WorkspaceShell(window: native, model: workspace, previewEmpty: false)
    defer { withExtendedLifetime(shell) {} }
    let remoteWindow = ConversationWindowModel(application: peer, kind: .single)
    let remoteToolbar = WorkspaceToolbar(model: remoteWindow, previewEmpty: false)
    let deviceItem = remoteToolbar.toolbar(remoteToolbar.toolbar, itemForItemIdentifier: ConversationToolbar.Item.device.identifier,
                                           willBeInsertedIntoToolbar: false)
    let badge = deviceItem?.view as? NSStackView
    let refreshItem = remoteToolbar.toolbar(remoteToolbar.toolbar, itemForItemIdentifier: ConversationToolbar.Item.reload.identifier,
                                            willBeInsertedIntoToolbar: false)
    remoteToolbar.refresh()
    let refresh = refreshItem?.view as? ToolbarButtonView
    precondition(refresh?.isEnabled == false && refresh?.toolTip?.contains("预览") == true
                 && refresh?.accessibilityHelp() == refresh?.toolTip, "禁用刷新时悬停和辅助功能都要说明原因")
    let feedback = remoteWindow.focused.store.reloadFeedback
    let idleSize = refresh?.fittingSize
    feedback.begin()
    remoteToolbar.refresh()
    precondition(refresh?.isWorking == true && refresh?.spinner?.superview === refresh && refresh?.isEnabled == false,
                 "刷新未完成时按钮须持续转动且不能再点")
    precondition(refresh?.imagePosition == .imageOnly && refresh?.fittingSize == idleSize,
                 "刷新时只显示转圈，不能露出按钮的默认标题或改变尺寸")
    feedback.finish(succeeded: true)
    remoteToolbar.refresh()
    precondition(refresh?.isWorking == true, "读取瞬间完成时也要看得到刷新发生过")
    RunLoop.main.run(until: Date().addingTimeInterval(1))
    precondition(refresh?.isWorking == false && refresh?.spinner == nil && refresh?.toolTip?.contains("已是最新") == true,
                 "内容没有变化时也要说明刷新已完成")
    RunLoop.main.run(until: Date().addingTimeInterval(1.6))
    precondition(feedback.phase == .idle, "完成提示须自行收起")
    precondition(deviceItem?.isHidden == false
                 && badge?.arrangedSubviews.contains { ($0 as? NSImageView)?.image != nil } == true
                 && badge?.arrangedSubviews.contains { ($0 as? NSTextField)?.stringValue.isEmpty == false } == true,
                 "远端工具栏须显示设备名称与图标")
    native.setContentSize(size)
    let view = native.contentView!.superview!
    view.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.2))
    view.layoutSubtreeIfNeeded()
    guard let operation = native.toolbar?.items.first(where: { $0.itemIdentifier == ConversationToolbar.Item.operations.identifier }),
          !operation.isHidden, let status = operation.view as? WorkspaceOperationsView,
          let progress = status.arrangedSubviews.compactMap({ $0 as? NSProgressIndicator }).first,
          let button = status.arrangedSubviews.compactMap({ $0 as? NSButton }).first,
          progress.style == .spinning, button.title.contains("正在重命名会话") else {
        fatalError("工具栏须显示会话整理队列")
    }
    func render(_ view: NSView, as name: String) {
        guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { fatalError("无法绘制整理队列") }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent(name + ".png"))
    }
    render(view, as: "management-toolbar")
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    let details = status.makeDetails()
    let popoverContent = NSWindow(contentRect: NSRect(origin: .zero, size: details.fittingSize), styleMask: [.borderless],
                                  backing: .buffered, defer: true)
    popoverContent.isReleasedWhenClosed = false
    popoverContent.contentView = details
    details.layoutSubtreeIfNeeded()
    render(details, as: "management-queue")
    let items = descendants(details)
    let labels = items.compactMap { $0 as? NSTextField }
    precondition(labels.contains { $0.stringValue == "本机合成设备" } && labels.contains { $0.stringValue == "远端合成设备" })
    precondition(labels.contains { $0.stringValue == "执行中" && $0.toolTip?.contains("不能取消") == true })
    let states = labels.filter { ["执行中", "已排队"].contains($0.stringValue) }
    let ends = states.map { $0.convert($0.bounds, to: details).maxX }
    precondition(states.contains { $0.stringValue == "已排队" } && ends.max()! - ends.min()! <= 1,
                 "可取消和执行中的操作须对齐状态列")
    for row in details.arrangedSubviews {
        guard let state = states.first(where: { $0.isDescendant(of: row) }) else { fatalError("整理操作缺少状态") }
        precondition(abs(state.convert(state.bounds, to: row).midY - row.bounds.midY) <= 1,
                     "显示设备名后，状态仍须相对整个操作居中")
    }
    let buttons = items.compactMap { $0 as? NSButton }
    precondition(!buttons.contains { $0.accessibilityIdentifier() == "cancel-management-\(activeID)" })
    guard let cancel = buttons.first(where: { $0.accessibilityIdentifier() == "cancel-management-\(waitingID)" }),
          let action = cancel.action else { fatalError("等待项缺少可操作的原生取消命令") }
    precondition(cancel.isEnabled && NSApp.sendAction(action, to: cancel.target, from: cancel), "等待项原生取消命令必须可操作")
    precondition(peer.directory.management.isEmpty, "原生按钮必须取消对应远端设备队列")
    precondition(!native.isVisible && !native.isKeyWindow && !popoverContent.isVisible && !NSApp.isActive)
    popoverContent.close()
    releasePeer.signal(); releaseLocal.signal()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    native.contentView = nil
    FileHandle.standardError.write(Data("PASS management native UI: waiting cancel enabled and actionable, running cancel absent, devices explicit, hidden rendered image\n".utf8))
}

@MainActor private func conversationManagementCancellationChecks() {
    func wait(_ ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(3)
        while !ready() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(ready(), "整理操作合成队列超时")
    }
    final class Effects: @unchecked Sendable {
        let lock = NSLock()
        private var performed: [String] = []
        func append(_ value: String) { lock.withLock { performed.append(value) } }
        var values: [String] { lock.withLock { performed } }
    }
    let device = DeviceStore.preview()
    let effects = Effects()
    let started = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
    var successes: [Set<String>] = []
    let watch = device.directory.managedConversations.sink { successes.append($0) }
    device.manageConversations(source: "正在执行", ids: ["active"], operation: {
        started.signal()
        _ = release.wait(timeout: .now() + 3)
        effects.append("active")
        return true
    }, apply: { _ in })
    precondition(started.wait(timeout: .now() + 3) == .success)
    let active = device.directory.management[0].id
    precondition(!device.cancelConversationManagement(active), "已执行但UI回报尚未到达时不能假取消")
    precondition(device.directory.management[0].running)
    device.manageConversations(source: "将取消", ids: ["cancelled"], operation: {
        effects.append("cancelled")
        return true
    }, apply: { _ in preconditionFailure("取消项不得应用结果") })
    let cancelled = device.directory.management.last!.id
    precondition(device.cancelConversationManagement(cancelled))
    precondition(!device.cancelConversationManagement(cancelled))
    device.manageConversations(source: "后续项", ids: ["next"], operation: {
        effects.append("next")
        return true
    }, apply: { _ in })
    release.signal()
    wait { device.directory.management.isEmpty }
    precondition(effects.values == ["active", "next"], "取消等待项不得执行原生修改，也不得阻止后续操作")
    precondition(successes == [["active"], ["next"]], "取消不发送完成事件，列表保留取消项选择")
    device.manageConversations(source: "部分删除", ids: ["deleted", "failed"], deleting: true,
                               operation: { Set(["deleted"]) }, completedIDs: { $0 }, apply: { _ in })
    wait { device.directory.management.isEmpty }
    precondition(successes.last == ["deleted"], "部分删除成功不能清除失败项选择")
    withExtendedLifetime(watch) {}
    FileHandle.standardError.write(Data("PASS management cancellation: waiting effects skipped, active race rejected, later work proceeds, cancelled selection retained\n".utf8))
}

@MainActor func workspaceShellChecks() {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    let device = DeviceStore.preview()
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.start(.open(WindowSeed(conversationID: "sample-0")))
    let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
                        styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
    host.isReleasedWhenClosed = false; host.isRestorable = false
    let shell = WorkspaceShell(window: host, model: model, previewEmpty: false)
    model.tools.move(.outline, to: .docked(.bottom))
    func settle() { for _ in 0..<5 { shell.split.view.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.05)) } }
    settle()
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    let actions = ["performClose:", "toggleSidebar:", "undo:", "velune_unhandledAction:"].map(NSSelectorFromString)
    func askResponders() -> Int {
        var asked = 0
        for view in descendants(host.contentView!) {
            for action in actions { _ = view.responds(to: action) }
            asked += 1
        }
        return asked
    }
    precondition(askResponders() > 0)
    let tabs = model.tabCount
    model.openInNewTab()
    settle()
    precondition(model.tabCount == tabs + 1, "新建标签")
    _ = askResponders()
    model.closeTab(model.focusedEditor.id)
    settle()
    precondition(model.tabCount == tabs, "关闭新建的标签")
    let asked = askResponders()
    var requested: [(ConversationWindowKind, WindowSeed)] = []
    model.openWorkspaceWindow = { kind, seed, _ in requested.append((kind, seed)) }
    precondition(device.enabledRuntimeInstances.isEmpty || model.canPerform(.newConversationWindow), "有运行时时可在新窗口中新建会话")
    model.perform(.newConversationWindow)
    if !device.enabledRuntimeInstances.isEmpty {
        precondition(requested.count == 1 && requested[0].0 == .single && requested[0].1.conversationID == nil
                     && requested[0].1.device == nil && requested[0].1.tab == nil, "在新窗口中新建会话：本机的会话窗口，不带会话")
        let single = ConversationWindowModel(application: device, kind: .single)
        single.start(.open(requested[0].1))
        settle()
        precondition(single.focused.store.isUnsentConversation, "新的会话窗口以未发送的新会话开始")
        for tab in single.allTabs { tab.close() }
        single.list.close()
    }
    precondition(descendants(host.contentView!).allSatisfy { ($0 as? NSSplitView).map { $0.delegate !== $0 } ?? true },
                 "分栏视图不能是自己的代理：AppKit 会把响应链询问转给代理而无限递归")
    host.toolbar = nil
    host.contentViewController = nil
    host.close()
    for tab in model.allTabs { tab.close() }
    model.list.close()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    withExtendedLifetime(shell) {}
    note("PASS window shell: a new tab opens and closes; \(asked) views answer responder-chain queries without recursion; a new conversation window is asked for (\(requested.count))")
}
#endif
