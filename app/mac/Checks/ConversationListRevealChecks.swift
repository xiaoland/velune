#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func conversationListRevealChecks() -> Never {
    let app = NSApplication.shared
    _ = app.setActivationPolicy(.prohibited)
    NativeCheck.require(app.activationPolicy() == .prohibited && !app.isActive)
    MacNativePersistenceGate.close()
    guard let home = ProcessInfo.processInfo.environment["VELUNE_COMPOSER_CHECK_HOME"], home.hasPrefix("/tmp/") else {
        NativeCheck.fail("会话列表检查需要隔离的 /tmp 目录")
    }
    let persistenceHome = URL(fileURLWithPath: home).appendingPathComponent("list-folding")
    try! FileManager.default.createDirectory(at: persistenceHome, withIntermediateDirectories: true)
    checkSessionOrder()
    checkToolbarCustomization()
    checkListKeyboardPreview()
    checkContextMenu()
    checkGroupFolding(home: persistenceHome)
    checkListScrollerStability()
    checkListPresentation()
    checkListProblems()
    checkListReveal()
    print("PASS session list reveal and group commands")
    exit(0)
}

@MainActor private func renameItem(in menu: NSMenu?) -> NSMenuItem? {
    menu?.items.first { $0.title == "重命名…" }
}

@MainActor private func checkContextMenu() {
    let device = DeviceStore.preview()
    seedList(device, ["selected", "other"].map { listCheckRow($0, group: .all) }, groups: [.all], grouping: .none)
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let list = SessionListViewController(window: model)
    _ = list.view
    list.refresh()
    let rows = list.snapshot.items.compactMap { $0.id.selection }
    let selected = NativeCheck.unwrap(rows.first { $0.conversation == "selected" }, "缺少选中的会话")
    let other = NativeCheck.unwrap(rows.first { $0.conversation == "other" }, "缺少要右击的会话")
    list.setSelection([selected])
    let index = NativeCheck.unwrap(list.snapshot.rowIndex[.row(other)], "选择后丢失右击目标")
    let menu = NativeCheck.unwrap(list.contextMenu(row: index), "右击会话未生成菜单")
    NativeCheck.require(["置顶", "重命名…", "归档"].allSatisfy { title in menu.items.contains { $0.title == title } }, "常用整理命令应在右键菜单一级")
    let rename = NativeCheck.unwrap(renameItem(in: menu), "会话菜单缺少重命名命令")
    let action = NativeCheck.unwrap(rename.action, "重命名命令未绑定操作")
    device.renameInPreview(other.conversation, title: "刷新后的标题")
    model.aggregated.rebuildSections()
    list.refresh()
    NativeCheck.require(model.aggregated.target(for: other)?.conversation.title == "刷新后的标题", "夹具应更新实时会话标题")
    NativeCheck.require(NSApp.sendAction(action, to: rename.target, from: rename))
    NativeCheck.require(model.renameTarget?.conversation.id == other.conversation && list.selection == [selected],
                 "整理命令应命中右击行，同时保留原选择")
    NativeCheck.require(model.renameTarget?.conversation.title == "other", "派发使用打开菜单时的会话快照")
    model.renameTarget = nil
    listCheckNote("PASS contextual row rename: everyday commands at the root, command preserves captured row, title and foreground selection")
}

@MainActor private func checkListPresentation() {
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }

    let header = SessionListHeaderView()
    header.update(text: "", filtered: false, canFilter: true, canCreate: true)
    let window = ListRevealCheckWindow(contentRect: NSRect(x: 0, y: 0, width: 240, height: 160),
                                       styleMask: .titled, backing: .buffered, defer: true)
    window.isReleasedWhenClosed = false
    window.contentView = header
    header.search.stringValue = "查询词"
    let editor = header.focusSearch()!
    var queries: [String] = []
    header.searchChanged = { queries.append($0) }
    let change = Notification(name: NSControl.textDidChangeNotification, object: header.search)
    editor.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: NSRange(location: 0, length: 3))
    header.controlTextDidChange(change)
    precondition(editor.hasMarkedText() && queries.isEmpty, "输入法组词期间不能发起侧栏搜索")
    editor.insertText("你", replacementRange: editor.markedRange())
    header.controlTextDidChange(change)
    precondition(queries.last == "你", "确认组词后搜索上屏文字")
    window.close()

    let group = SessionListGroupHeaderCell(frame: NSRect(x: 0, y: 0, width: 240, height: 31))
    group.configure(.init(title: "合成 Aster", help: "/synthetic/aster", count: 21, statuses: [.unread],
                          expanded: true, allowsCollapse: true, canCreate: true, review: false,
                          canMarkRead: false), toggle: {}, create: {}, markRead: {})
    let groupLabels = descendants(group).compactMap { $0 as? NSTextField }
    let count = groupLabels.first { $0.accessibilityLabel() == "21 个会话" }!
    let groupButtons = descendants(group).compactMap { $0 as? NSButton }
    let disclosure = groupButtons.first { $0.accessibilityLabel() == "收起合成 Aster" }!
    let create = groupButtons.first { $0.toolTip == "在「合成 Aster」中新建会话" }!
    group.layoutSubtreeIfNeeded()
    let groupTitle = groupLabels.first { $0.stringValue == "合成 Aster" }!
    let leading = group.convert(groupTitle.bounds, from: groupTitle).minX
    precondition(!disclosure.isHidden && !count.isHidden && create.isHidden)
    precondition(group.convert(count.bounds, from: count).maxX >= group.bounds.maxX - 8)
    group.setHovered(true)
    precondition(count.isHidden && !create.isHidden && create.accessibilityLabel() == "在合成 Aster中新建会话")
    group.setHovered(false)
    precondition(!count.isHidden && create.isHidden)
    if let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] {
        let path = URL(fileURLWithPath: output, isDirectory: true)
        let shelf = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 280, height: 80), styleMask: .borderless,
                             backing: .buffered, defer: false)
        shelf.isReleasedWhenClosed = false
        let background = EnvironmentSurface(frame: shelf.contentView!.bounds)
        group.frame.origin = NSPoint(x: 20, y: 25)
        background.addSubview(group)
        shelf.contentView = background
        SettingsRedesignCheck.capture(shelf, to: path, as: "session-list-disclosure-expanded")
        group.setHovered(true)
        SettingsRedesignCheck.capture(shelf, to: path, as: "session-list-disclosure-hover")
        group.setHovered(false)
        _ = shelf.makeFirstResponder(disclosure)
        SettingsRedesignCheck.capture(shelf, to: path, as: "session-list-disclosure-focus")
        group.configure(.init(title: "合成 Aster", help: "/synthetic/aster", count: 21, statuses: [.unread],
                              expanded: false, allowsCollapse: true, canCreate: true, review: false,
                              canMarkRead: false), toggle: {}, create: {}, markRead: {})
        SettingsRedesignCheck.capture(shelf, to: path, as: "session-list-disclosure-collapsed")
        group.removeFromSuperview()
        shelf.close()
    }
    group.configure(.init(title: "合成 Aster", help: "/synthetic/aster", count: 21, statuses: [.running],
                          expanded: false, allowsCollapse: false, canCreate: true, review: false,
                          canMarkRead: false), toggle: {}, create: {}, markRead: {})
    group.layoutSubtreeIfNeeded()
    precondition(disclosure.isHidden && group.convert(groupTitle.bounds, from: groupTitle).minX == leading,
                 "搜索隐藏折叠按钮时组标题不能跳动")
    let progress = descendants(group).compactMap { $0 as? NSProgressIndicator }.first!
    precondition(!progress.isHidden && progress.style == .spinning && progress.accessibilityLabel() == "有会话正在运行")

    let diagnostic = String(repeating: "合成诊断的完整内容。", count: 35)
    let page = SessionListAuxiliaryCell()
    var pages = 0
    page.page(loaded: 16, total: 21, loading: false, error: nil, source: nil) { pages += 1 }
    let more = descendants(page).compactMap { $0 as? NSButton }.first!
    precondition(more.accessibilityTitle() == "显示其余 5 个会话（16 / 21）")
    more.performClick(nil)
    precondition(pages == 1)
    page.page(loaded: 16, total: 21, loading: false, error: diagnostic, source: nil) { pages += 1 }
    more.performClick(nil)
    precondition(pages == 2)
    precondition(descendants(page).compactMap { $0 as? NSTextField }.contains { $0.stringValue == diagnostic && $0.isSelectable })
    listCheckNote("PASS session list diagnostics, group labels and quick actions, and pagination progress")
}

@MainActor private func checkListProblems() {
    let local = DeviceStore.preview()
    let model = ConversationWindowModel(application: local, kind: .workspace)
    let list = model.aggregated
    let runtime = local.runtimeInstances[0].id
    let group = ConversationGroupKey.runtime(runtimeId: runtime)
    let archive = HistoryFailure(runtimeId: runtime, stage: .archive, conversationId: nil,
        failure: Failure(message: "synthetic archive outage", code: "archive", phase: "history_archive", currentRevision: nil, failureClass: .unavailable),
        health: nil)
    let page = HistoryFailure(runtimeId: runtime, stage: .summary, conversationId: "missing-page-row",
        failure: Failure(message: "synthetic page outage", code: "summary", phase: "history_summary", currentRevision: nil, failureClass: .unavailable),
        health: nil)
    let row = listCheckRow("已加载会话", group: group)
    func snapshot(_ owned: [ConversationListFailure]) -> SessionListSnapshot {
        seedList(local, [row], groups: [group], grouping: .runtime, more: [group],
                 failures: [archive, page], listFailures: owned)
        list.rebuildSections()
        return SessionListSnapshot(window: model, sections: list.sections, key: false)
    }
    func pageErrors(_ snapshot: SessionListSnapshot) -> [String] {
        snapshot.items.compactMap { item in
            guard case .page(_, _, let error, _) = item.content else { return nil }
            return error
        }
    }
    let failed = snapshot([.init(group: group, diagnostic: page)])
    precondition(!failed.items.contains { if case .deviceError = $0.content { return true }; return false })
    precondition(pageErrors(failed) == ["synthetic page outage"])
    precondition(pageErrors(snapshot([])).isEmpty)
    precondition(local.historyFailures.contains(archive))
    listCheckNote("PASS archive diagnostics stay in the device log and only the requested page shows a retry")
}

@MainActor private func checkGroupFolding(home: URL) {
    let device = DeviceStore.preview()
    let peer = DeviceStore.preview(peerID: "list-peer")
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let list = model.aggregated
    let devices: [AggregatedListModel.Device] = [.init(peerID: nil, store: device, name: "Mac"),
                                                  .init(peerID: peer.peerID, store: peer, name: "同事电脑")]
    list.updateDevices(devices)
    let mixed = [listCheckRow("local", group: longProject), listCheckRow("shared", group: longProject, cwd: "/synthetic/shared/a"),
                 listCheckRow("another", group: lastProject, cwd: "/synthetic/last")]
    seedList(device, mixed, groups: [longProject, lastProject], grouping: .project)
    seedList(peer, [listCheckRow("peer", group: longProject, cwd: "/synthetic/shared/b")], groups: [longProject], grouping: .project)

    let native = SessionListViewController(window: model)
    _ = native.view
    func menuItem(_ collapsed: Bool) -> NSMenuItem {
        let menu = NSMenu.workspace()
        native.menus.populateFilter(menu)
        let grouping = menu.item(withTitle: L10n.text("分组"))!.submenu!
        return grouping.item(withTitle: collapsed ? L10n.text("折叠全部组") : L10n.text("全部展开"))!
    }
    func buttons(collapse: Bool, expand: Bool) {
        NativeCheck.require((model.listGroupCollapseDisabledReason(true) == nil) == collapse)
        NativeCheck.require((model.listGroupCollapseDisabledReason(false) == nil) == expand)
        for (collapsed, enabled) in [(true, collapse), (false, expand)] {
            let item = menuItem(collapsed)
            NativeCheck.require(item.isEnabled == enabled)
            if !enabled { NativeCheck.require(item.toolTip == model.listGroupCollapseDisabledReason(collapsed)) }
        }
    }
    func roundTrip(_ name: String, deviceGroups: Set<ConversationGroupKey>, sharedGroups: Set<String>, status: Bool = false) {
        var intentChanges = 0
        let onIntentChanged = list.onIntentChanged, hostPreferences = device.directory.preferences
        list.onIntentChanged = { intentChanges += 1; onIntentChanged?() }
        defer { list.onIntentChanged = onIntentChanged }
        model.setListGroupsCollapsed(true)
        buttons(collapse: false, expand: true)
        NativeCheck.require(Set(model.listBrowser.collapsed) == deviceGroups && Set(list.collapsed) == sharedGroups, name)
        NativeCheck.require(device.directory.preferences == hostPreferences && (!status || !list.statusIdleExpanded), name)
        model.setListGroupsCollapsed(true)
        model.setListGroupsCollapsed(false)
        buttons(collapse: true, expand: false)
        NativeCheck.require(model.listBrowser.collapsed.isEmpty && list.collapsed.isEmpty, name)
        NativeCheck.require(!status || list.statusIdleExpanded, name)
        model.setListGroupsCollapsed(false)
        NativeCheck.require(intentChanges == (deviceGroups.isEmpty ? 0 : 2) + (sharedGroups.isEmpty ? 0 : 2), name)
        NativeCheck.require(device.directory.preferences == hostPreferences, name)
        listCheckNote("PASS group commands \(name): \(intentChanges) window intent changes across two transitions")
    }
    list.setFilter(.local)
    model.listBrowser.restore(device.directory.preferences!)
    waitForList("单设备项目组") { list.sections.count == 2 }
    buttons(collapse: true, expand: false)
    if CommandLine.arguments.contains("--list-reveal-skip-mixed-project-fold") {
        listCheckNote("SKIP single-device projects")
    } else {
        roundTrip("single-device projects", deviceGroups: [longProject, lastProject], sharedGroups: [])
    }
    let runtime = ConversationGroupKey.runtime(runtimeId: "sample-instance")
    seedList(device, [listCheckRow("agent", group: runtime), listCheckRow("pin", group: .pinned)], groups: [.pinned, runtime], grouping: .runtime)
    model.listBrowser.restore(device.directory.preferences!)
    waitForList("代理分组") { list.sections.map(\.key) == [.pinned, runtime] }
    roundTrip("runtime", deviceGroups: [.pinned, runtime], sharedGroups: [])

    native.refresh()
    let agent = native.snapshot.items.compactMap { $0.id.selection }.first { $0.conversation == "agent" }!
    native.setSelection([agent])
    seedList(device, [listCheckRow("agent", group: .all)], groups: [.all], grouping: .none)
    model.listBrowser.restore(device.directory.preferences!)
    waitForList("无组头的会话列表") { list.sections.map(\.key) == [.all] }
    native.refresh()
    NativeCheck.require(native.selectedRows.map(\.conversation) == ["agent"] && !native.selection.contains(agent),
                 "分组切换后高亮应跟随同一设备上的选中会话")
    buttons(collapse: false, expand: false)
    seedList(device, [listCheckRow("agent", group: .all), listCheckRow("pin", group: .pinned)], groups: [.pinned, .all], grouping: .none)
    waitForList("有置顶的会话列表") { list.sections.map(\.key) == [.pinned, .all] }
    roundTrip("ungrouped + pinned", deviceGroups: [.pinned, .all], sharedGroups: [])
    seedList(device, [], groups: [], grouping: .none)
    waitForList("空列表") { list.sections.isEmpty }
    buttons(collapse: false, expand: false)

    let statuses = [listCheckRow("waiting", group: longProject, unread: true, failed: true),
                    listCheckRow("running", group: longProject), listCheckRow("review", group: longProject, unread: true),
                    listCheckRow("read", group: longProject), listCheckRow("pin", group: .pinned)]
    seedList(device, statuses, groups: [.pinned, longProject], grouping: .status)
    model.listBrowser.restore(device.directory.preferences!)
    device.setBackgroundAdmissionActivity(running: ["running"])
    waitForList("五个状态组") { list.sections.count == 5 && list.sections.allSatisfy { $0.statusRows != nil } }
    buttons(collapse: true, expand: true)
    roundTrip("status including idle", deviceGroups: [], sharedGroups: Set(list.sections.dropLast().map(\.id)), status: true)
    list.setSearchText("read")
    buttons(collapse: false, expand: false)
    model.setListGroupsCollapsed(true)
    NativeCheck.require(list.statusIdleExpanded && list.collapsed.isEmpty)
    list.setSearchText("")

    func reload() -> AggregatedListPersistence { .init(home: home) { NativeCheck.fail($0.localizedDescription) } }
    let persisted = AggregatedListModel(local: device, hub: nil, persistence: reload())
    persisted.setCollapsed(persisted.sections, true)
    waitForList("状态折叠须写入磁盘") {
        let intent = reload().intent
        return intent.collapsed.count == 4 && intent.statusIdleExpanded != true
    }
    persisted.setCollapsed(persisted.sections, false)
    waitForList("状态展开须写入磁盘") {
        let intent = reload().intent
        return intent.collapsed.isEmpty && intent.statusIdleExpanded == true
    }
    seedList(device, mixed, groups: [longProject, lastProject], grouping: .project)
    model.listBrowser.restore(device.directory.preferences!)
    waitForList("源项目组恢复为可拖动行") { list.sections.count == 2 && !list.groupsByStatus }
    native.refresh()
    let sections = native.snapshot.sections
    let source = sections[1]
    let row = native.snapshot.rowIndex[.header(source.id)]!
    let payload = native.tableView(native.tableView, pasteboardWriterForRow: row) as! NSPasteboardItem
    NativeCheck.require(payload.types == [SessionListViewController.groupType] && payload.string(forType: SessionListViewController.groupType) == source.id)
    native.moveGroup(source, before: sections[0].id)
    NativeCheck.require(model.listBrowser.groupSort == .manual && model.listBrowser.groupOrder.prefix(2) == [source.key, sections[0].key],
                 "源项目组换序必须保存手动顺序")
    listCheckNote("PASS native group drag payload and manual order action")
    model.noteWindowClosed()
}

private final class ListRevealCheckWindow: NSWindow {
    var testBackingScale: CGFloat?
    override var backingScaleFactor: CGFloat { testBackingScale ?? super.backingScaleFactor }
}

@MainActor private func checkListReveal() {
    let device = DeviceStore.preview()
    let long = (0..<50).map { listCheckRow(String(format: "row-%02d", $0), group: longProject) }
    let tail = [listCheckRow("fork-parent", group: lastProject, cwd: "/synthetic/last"),
                listCheckRow("fork-child", group: lastProject, cwd: "/synthetic/last", fork: "fork-parent")]
    seedList(device, long + tail, groups: [longProject, lastProject], grouping: .project)
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.tools.bottomHeight = 210
    model.focused.store.selectConversation(id: "row-45")
    let firstTab = model.focused
    model.openInNewTab(model.application.address(of: "row-48"))
    let secondTab = model.focused
    precondition(secondTab !== firstTab && secondTab.store.selectedConversationID == "row-48")
    model.selectTab(firstTab.id)
    let window = ListRevealCheckWindow(contentRect: NSRect(x: 0, y: 0, width: 1050, height: 590),
                                       styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
    window.isReleasedWhenClosed = false
    window.isRestorable = false
    let shell = WorkspaceShell(window: window, model: model, previewEmpty: false)
    window.setContentSize(NSSize(width: 1050, height: 590))

    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    func layout() {
        shell.split.view.layoutSubtreeIfNeeded()
        for window in NSApp.windows { window.contentView?.superview?.layoutSubtreeIfNeeded() }
    }
    func table(at place: ToolPlace) -> NSTableView? {
        let root: NSView?
        switch place {
        case .docked(.left): root = shell.split.sidebarItem.viewController.view
        case .docked(.right): root = shell.split.inspectorItem.viewController.view
        case .docked(.bottom): root = descendants(shell.split.contentItem.viewController.view).compactMap { ($0 as? EditorColumnView)?.bottomArea }.first
        case .window: root = NSApp.windows.compactMap { $0 as? ToolWindow }.first {
            $0.kind == .list && model.detached.isHost($0)
        }?.contentView
        case .builtIn: root = nil
        }
        return root.flatMap { descendants($0).compactMap { $0 as? SessionListTableView }.first }
    }
    func awaitTable(_ place: ToolPlace, label: String = "manual scroll") -> NSTableView {
        let deadline = Date().addingTimeInterval(3)
        repeat {
            layout()
            if let table = table(at: place), table.numberOfRows >= 51 && !table.visibleRect.isEmpty { return table }
            runListLoop()
        } while Date() < deadline
        let table = table(at: place)
        fatalError("\(label) \(place) 表格行数 \(table?.numberOfRows ?? -1)，视口 \(String(describing: table?.visibleRect))，停靠布局 \(shell.split.splitView.subviews.map(\.frame))")
    }
    func expect(_ index: Int, id: String? = nil, selected: Bool = false, place: ToolPlace,
                label: String, before: NSRect = .zero) {
        let table = awaitTable(place, label: label)
        let deadline = Date().addingTimeInterval(3)
        func visible() -> Bool {
            layout()
            guard index < table.numberOfRows, table.visibleRect.contains(table.rect(ofRow: index)) else { return false }
            if let id {
                guard let row = table.rowView(atRow: index, makeIfNecessary: true),
                      descendants(row).contains(where: { ($0 as? SessionListRowCell)?.rowID?.conversation == id }) else { return false }
            }
            return !selected || table.selectedRowIndexes == IndexSet(integer: index)
        }
        while !visible() && Date() < deadline { runListLoop() }
        let controller = (table as? SessionListTableView)?.controller
        let revealState = "active=\(controller?.visible ?? false) pending=\(controller?.needsReveal ?? false) target=\(controller?.revealTarget() != nil) document=\(table.bounds)"
        let actualID = controller?.item(at: index)?.id.selection?.conversation
        precondition(visible(), "\(label) \(revealState) 目标行 \(index) \(actualID ?? "∅") \(table.rect(ofRow: index))，视口 \(table.visibleRect)，选择 \(Array(table.selectedRowIndexes))")
        listCheckNote("PASS \(label): visibleRect \(before) → \(table.visibleRect), row \(index) \(table.rect(ofRow: index)), \(table.numberOfRows) native rows")
    }
    func scrollAway(_ table: NSTableView, from row: Int) -> NSRect {
        layout()
        let scroll = table.enclosingScrollView!
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
        layout()
        runListLoop(0.07)
        precondition(!table.visibleRect.isEmpty && !table.visibleRect.intersects(table.rect(ofRow: row)),
                     "手动移出目标行 \(row) 后的视口 \(table.visibleRect)")
        return table.visibleRect
    }
    func reopenLeft() {
        model.tools.collapse(.left)
        waitForList("左栏已收起") { shell.split.sidebarItem.isCollapsed }
        model.tools.showArea(.left)
        waitForList("左栏已展开") { !shell.split.sidebarItem.isCollapsed }
    }
    let left = ToolPlace.docked(.left)
    let right = ToolPlace.docked(.right)
    let bottom = ToolPlace.docked(.bottom)
    let detached = ToolPlace.window
    expect(46, id: "row-45", selected: true, place: left, label: "initial left appearance")
    let list = awaitTable(left) as! SessionListTableView
    let controller = list.controller!
    precondition(list.accessibilityLabel() == "边栏")
    precondition(renameItem(in: controller.contextMenu(row: 46)) != nil)
    precondition(controller.groupDropDestination(at: NSPoint(x: 15, y: list.rect(ofRow: 2).midY)) == controller.snapshot.orderable.first)
    precondition(controller.groupDropDestination(at: NSPoint(x: 15, y: list.rect(ofRow: 46).midY)) == controller.snapshot.orderable.last)
    precondition(controller.groupDropDestination(at: NSPoint(x: 15, y: list.rect(ofRow: list.numberOfRows - 1).midY)) == nil)
    listCheckNote("PASS session list group-drop destinations cover both halves and the final insertion")
    let saved = AppearancePreferences.shared.values
    let clip = controller.scrollView.contentView
    clip.scroll(to: NSPoint(x: clip.bounds.minX, y: list.rect(ofRow: 16).minY + 6))
    controller.scrollView.reflectScrolledClipView(clip)
    let oldHeight = list.rect(ofRow: 16).height
    var large = saved
    large.ui = .extraLarge
    large.zoomPercent = 150
    AppearancePreferences.shared.values = large
    waitForList("侧栏行高随界面字体和缩放增长") {
        layout()
        return list.rect(ofRow: 16).height > oldHeight
    }
    precondition(list.rows(in: list.visibleRect).location == 16, "字号改变后应保留视口首行")
    AppearancePreferences.shared.values = saved
    waitForList("侧栏行高恢复") { layout(); return list.rect(ofRow: 16).height == oldHeight }
    precondition(list.rows(in: list.visibleRect).location == 16, "缩放还原后应保留视口首行")
    listCheckNote("PASS sidebar zoom: larger rows and retained reading position")
    WorkspaceWindows.shared.setKeyWindowForCheck(window)
    let docked = awaitTable(left) as! SessionListTableView
    precondition(window.makeFirstResponder(docked))
    let point = docked.convert(NSPoint(x: docked.visibleRect.midX, y: docked.visibleRect.midY), to: nil)
    _ = model.handleMouseDown(NSEvent.mouseEvent(with: .leftMouseDown, location: point, modifierFlags: [],
        timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1)!)
    key(in: window, 0, "a")
    let dockedSearch = docked.controller!.header.search
    precondition((dockedSearch.currentEditor() as? NSTextView)?.string == "a", "列表首键应交给搜索框")
    model.listSearch = ""
    model.focused.focusTranscript()
    precondition(window.firstResponder is TranscriptDocumentView)
    model.find()
    precondition(model.focused.find.isShown, "切到正文后，查找不能沿用上次点过的停靠列表")
    model.focused.find.isShown = false
    WorkspaceWindows.shared.setKeyWindowForCheck(nil)
    var before = scrollAway(awaitTable(left), from: 46)
    shell.split.sidebarItem.isCollapsed = true
    waitForList("原生左栏收起") { !model.tools.isOpen(.list) }
    shell.split.sidebarItem.isCollapsed = false
    expect(46, id: "row-45", selected: true, place: left, label: "left native split expand", before: before)
    window.setContentSize(NSSize(width: 1050, height: 392))
    layout()
    runListLoop(0.12)
    for scale: CGFloat in [1, 2] {
        window.testBackingScale = scale
        let table = awaitTable(left)
        let clip = table.enclosingScrollView!.contentView
        let rowRect = table.rect(ofRow: 46)
        let desired = ceil(rowRect.maxY - clip.bounds.height + 20)
        clip.scroll(to: NSPoint(x: clip.bounds.minX, y: desired))
        table.enclosingScrollView!.reflectScrolledClipView(clip)
        runListLoop(0.12)
        let origin = clip.bounds.origin
        precondition(table.visibleRect.contains(table.rect(ofRow: 46)))
        ShellMotionUpdates.counts = [:]
        let controller = (table as! SessionListTableView).controller!
        let structuralUpdates = controller.structuralUpdates
        reopenLeft()
        runListLoop(0.35)
        precondition(controller.structuralUpdates == structuralUpdates)
        precondition(awaitTable(left) === table)
        precondition(clip.bounds.origin == origin && ShellMotionUpdates.counts?[.nativeScroll] == nil
                     && ShellMotionUpdates.counts?[.proxyScroll] == nil, "可见行须保留精确滚动原点 \(origin) → \(clip.bounds.origin)")
        before = scrollAway(table, from: 46)
        reopenLeft()
        expect(46, id: "row-45", selected: true, place: left, label: "native reveal at \(scale)×", before: before)
        runListLoop(0.12)
        let unaligned = table.rect(ofRow: 46).midY - clip.bounds.height / 2
        precondition(unaligned != unaligned.rounded() && clip.bounds.minY == (unaligned * scale).rounded() / scale,
                     "\(scale)× 须把未受边界限制的半点中心 \(unaligned) 对齐，实际 \(clip.bounds.origin)")
        precondition(ShellMotionUpdates.counts?[.nativeScroll, default: 0] ?? 0 > 0 && ShellMotionUpdates.counts?[.proxyScroll] == nil)
        precondition([clip.bounds.minX, clip.bounds.minY].allSatisfy { $0 * scale == ($0 * scale).rounded() },
                     "\(scale)× 的滚动原点须对齐到背板像素，实际 \(clip.bounds.origin)")
        listCheckNote("PASS \(scale)× backing pixels and exact already-visible origin \(origin)")
    }
    ShellMotionUpdates.counts = nil
    let reused = (awaitTable(left) as! SessionListTableView).controller!
    precondition(reused.reusedCells > 0 && reused.reusedRows > 0, "远距滚动必须复用表格行与单元格")
    listCheckNote("PASS native row and cell reuse: \(reused.reusedRows) rows, \(reused.reusedCells) cells")
    window.testBackingScale = nil
    window.setContentSize(NSSize(width: 1050, height: 590))
    layout()
    runListLoop(0.12)
    before = scrollAway(awaitTable(left), from: 49)
    model.tools.toggleEditorOnly()
    waitForList("仅编辑区收起列表") { shell.split.sidebarItem.isCollapsed }
    model.selectTab(secondTab.id)
    model.tools.toggleEditorOnly()
    expect(49, id: "row-48", selected: true, place: left, label: "restore editor-only with changed tab", before: before)

    for (place, side) in [(right, DockSide.right), (bottom, .bottom)] {
        model.choose(.place(place), for: .list)
        expect(49, id: "row-48", selected: true, place: place, label: "move to \(side)")
        before = scrollAway(awaitTable(place), from: 49)
        model.tools.collapse(side)
        runListLoop(0.35)
        model.tools.showArea(side)
        expect(49, id: "row-48", selected: true, place: place, label: "reopen \(side)", before: before)
    }
    model.tools.bottomHeight = 330
    model.tools.move(.outline, to: .docked(.bottom))
    waitForList("列表须重新挂载在共享底部区域") {
        layout()
        guard let width = table(at: bottom)?.visibleRect.width else { return false }
        return width > 0 && width < 700
    }
    expect(49, id: "row-48", selected: true, place: bottom, label: "mount in shared area")
    before = scrollAway(awaitTable(bottom), from: 49)
    model.tools.hide(.list)
    waitForList("同区仅保留大纲") { model.tools.isOpen(.outline) && table(at: bottom) == nil }
    model.tools.show(.list)
    expect(49, id: "row-48", selected: true, place: bottom, label: "show beside another tool", before: before)

    model.choose(.place(detached), for: .list)
    expect(49, id: "row-48", selected: true, place: detached, label: "detach while open")
    let detachedTable = awaitTable(detached)
    let listWindow = detachedTable.window!
    precondition(listWindow !== window && listWindow.makeFirstResponder(detachedTable))
    func key(in host: NSWindow, _ code: UInt16, _ text: String, flags: NSEvent.ModifierFlags = []) {
        let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
                                   windowNumber: host.windowNumber, context: nil, characters: text,
                                   charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
        host.firstResponder?.keyDown(with: event)
    }
    let other = NSTextView(frame: NSRect(x: 0, y: 0, width: 100, height: 40))
    window.contentView!.addSubview(other)
    precondition(window.makeFirstResponder(other))
    key(in: window, 0, "a")
    precondition(other.string == "a" && model.listSearch.isEmpty, "后台独立列表不能接管主窗输入")
    other.removeFromSuperview()
    key(in: listWindow, 36, "\r")
    precondition(model.renameTarget?.conversation.id == "row-48")
    model.renameTarget = nil
    key(in: listWindow, 51, "\u{7f}", flags: .command)
    precondition(model.deleteTargets.map(\.id) == ["row-48"])
    model.deleteTargets = []
    WorkspaceWindows.shared.setKeyWindowForCheck(window)
    model.find()
    precondition(model.focused.find.isShown, "键盘切回主窗后，独立列表不能截走查找")
    model.focused.find.isShown = false
    WorkspaceWindows.shared.setKeyWindowForCheck(listWindow)
    model.find()
    let search = (detachedTable as! SessionListTableView).controller!.header.search
    precondition(search.currentEditor() != nil && search.currentEditor() === listWindow.firstResponder)
    model.find()
    precondition(search.currentEditor() === listWindow.firstResponder && !model.focused.find.isShown,
                 "字段编辑器应当仍归独立列表")
    WorkspaceWindows.shared.setKeyWindowForCheck(nil)
    before = scrollAway(detachedTable, from: 49)
    model.tools.hide(.list)
    waitForList("独立列表收起") { table(at: detached) == nil }
    model.selectTab(firstTab.id)
    model.tools.show(.list)
    expect(46, id: "row-45", selected: true, place: detached, label: "resurface detached after changing tabs", before: before)
    before = scrollAway(awaitTable(detached), from: 46)
    model.tools.bottomHeight += 20
    model.tools[.list].pinned.toggle()
    model.objectWillChange.send()
    runListLoop(0.35)
    precondition(awaitTable(detached).visibleRect == before, "手动滚动须在无关更新后保持")
    listCheckNote("PASS open list kept manual viewport \(before)")

    model.aggregated.setForkCollapsed("local‖fork-parent", true)
    model.focused.store.selectConversation(id: "fork-child")
    model.choose(.place(left), for: .list)
    expect(52, id: "fork-parent", place: left, label: "collapsed fork ancestor")
    precondition(awaitTable(left).numberOfRows == 53 && model.aggregated.collapsedForks.contains("local‖fork-parent"))
    let foldedList = (awaitTable(left) as! SessionListTableView).controller!
    SettingsRedesignCheck.listBranch(window, table: foldedList.tableView, at: 52) { collapsed in
        model.aggregated.setForkCollapsed("local‖fork-parent", collapsed)
        foldedList.refresh()
    }
    let parentID = foldedList.item(at: 52)!.id.selection!
    let hiddenID = AggregatedRowID(section: parentID.section, conversation: "fork-child")
    foldedList.setSelection([parentID, hiddenID])
    let delete = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
                                  windowNumber: window.windowNumber, context: nil, characters: "\u{7f}",
                                  charactersIgnoringModifiers: "\u{7f}", isARepeat: false, keyCode: 51)!
    precondition(foldedList.handleKey(delete) && model.deleteTargets.map(\.id) == ["fork-parent"],
                 "删除确认不能带上已折叠、看不见的选择")
    precondition(renameItem(in: foldedList.contextMenu(row: 52)) != nil,
                 "右键菜单应以实际显示的选择为准")
    model.deleteTargets = []
    foldedList.setSelection([hiddenID])
    before = scrollAway(awaitTable(left), from: 52)
    model.tools.collapse(.left)
    runListLoop(0.35)
    model.tools.showArea(.left)
    expect(52, id: "fork-parent", place: left, label: "collapsed fork ancestor after expand", before: before)

    model.aggregated.setCollapsed(model.aggregated.sections.last!, true)
    before = scrollAway(awaitTable(left), from: 51)
    model.tools.collapse(.left)
    runListLoop(0.35)
    model.tools.showArea(.left)
    expect(51, place: left, label: "collapsed project header", before: before)
    precondition(awaitTable(left).numberOfRows == 52 && model.aggregated.isCollapsed(model.aggregated.sections.last!))

    model.aggregated.setFilter(.local)
    let sourceGroup = model.aggregated.sections.last!
    model.setListGroupsCollapsed(true, sections: [sourceGroup])
    seedList(device, long + tail, groups: [longProject, lastProject], grouping: .project, collapsed: [lastProject])
    waitForList("核心折叠后省略组内会话行") { model.aggregated.sections.last?.conversations.isEmpty == true }
    before = scrollAway(awaitTable(left), from: 51)
    model.tools.collapse(.left)
    runListLoop(0.35)
    model.tools.showArea(.left)
    expect(51, place: left, label: "collapsed source header without loaded rows", before: before)

    let review = (0..<50).map { listCheckRow(String(format: "review-%02d", $0), group: longProject, unread: true) }
    seedList(device, review + [listCheckRow("read", group: longProject)], groups: [longProject], grouping: .status)
    model.listBrowser.restore(device.directory.preferences!)
    waitForList("已读保持默认折叠") { model.aggregated.sections.last?.key == .status(status: .idle) && !model.aggregated.statusIdleExpanded }
    model.focused.store.selectConversation(id: "read")
    before = scrollAway(awaitTable(left), from: 51)
    model.tools.collapse(.left)
    runListLoop(0.35)
    model.tools.showArea(.left)
    expect(51, place: left, label: "default-collapsed idle header", before: before)
    precondition(awaitTable(left).numberOfRows == 52 && !model.aggregated.statusIdleExpanded)

    before = scrollAway(awaitTable(left), from: 51)
    model.tools.collapse(.left)
    model.tools.showArea(.left)
    model.tools.collapse(.left)
    runListLoop(0.35)
    model.openInNewTab()
    precondition(model.focused.store.selectedConversationID.map(ConversationStore.isDraftConversation) != false,
                 "新标签页须是空白草稿")
    model.tools.showArea(.left)
    runListLoop(0.35)
    precondition(awaitTable(left).visibleRect == before, "空白标签页不应接收上一次展开的滚动")
    listCheckNote("PASS cancelled reveal and blank tab kept viewport \(before)")

    let paged = listCheckRow("last-page-target", group: lastProject, cwd: "/synthetic/last")
    seedList(device, long + [paged], groups: [longProject, lastProject], grouping: .project, more: [longProject])
    model.listBrowser.restore(device.directory.preferences!)
    model.focused.store.selectConversation(id: "last-page-target")
    waitForList("分页行须挂载在下一组前") { table(at: left)?.numberOfRows == 54 }
    before = scrollAway(awaitTable(left), from: 53)
    ShellMotionUpdates.counts = [:]
    reopenLeft()
    expect(53, id: "last-page-target", selected: true, place: left, label: "flat index after pagination row", before: before)
    runListLoop(0.12)
    precondition(ShellMotionUpdates.counts?[.proxyScroll] == nil)

    let reviewKey = ConversationGroupKey.status(status: .review)
    let idleKey = ConversationGroupKey.status(status: .idle)
    let matches = (0..<50).map { listCheckRow(String(format: "match-row-%02d", $0), group: reviewKey, unread: true) }
    seedList(device, matches + [listCheckRow("match-last", group: idleKey)], groups: [reviewKey, idleKey],
             grouping: .status, more: [reviewKey])
    model.listBrowser.restore(device.directory.preferences!)
    model.listSearch = "match"
    model.focused.store.selectConversation(id: "match-last")
    waitForList("搜索截断提示须挂载在下一组前") { model.aggregated.searchText == "match" && table(at: left)?.numberOfRows == 54 }
    before = scrollAway(awaitTable(left), from: 53)
    ShellMotionUpdates.counts = [:]
    reopenLeft()
    expect(53, id: "match-last", selected: true, place: left, label: "flat index after search truncation row", before: before)
    runListLoop(0.12)
    precondition(ShellMotionUpdates.counts?[.proxyScroll] == nil, "截断提示不能使会话行退回代理定位")
    model.listSearch = "match-row"
    waitForList("焦点会话已被搜索筛出") { model.aggregated.searchText == "match-row" && table(at: left)?.numberOfRows == 52 }
    let filteredTable = awaitTable(left)
    filteredTable.scrollRowToVisible(0)
    runListLoop(0.12)
    before = filteredTable.visibleRect
    ShellMotionUpdates.counts = [:]
    reopenLeft()
    runListLoop(0.35)
    precondition(filteredTable.visibleRect == before && ShellMotionUpdates.counts?[.nativeScroll] == nil
                 && ShellMotionUpdates.counts?[.proxyScroll] == nil, "过滤掉的焦点会话不能移动列表")
    ShellMotionUpdates.counts = nil
    listCheckNote("PASS filtered focused conversation kept viewport \(before)")
    model.noteWindowClosed()
    window.close()
}
#endif
