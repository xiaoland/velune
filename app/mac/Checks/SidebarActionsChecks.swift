#if VELUNE_DEV_CHECKS
import AppKit

@MainActor final class SidebarCheckCanvas: NSView {
    var selection: NSRect?
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
        if let selection {
            NSColor.selectedContentBackgroundColor.setFill()
            selection.fill()
        }
    }
}

@MainActor func sidebarActionsChecks(home: URL) {
    precondition(NSApp.windows.isEmpty && !NSApp.isActive, "离屏检查入口不能创建或激活窗口")
    let preferences = UserDefaults.standard.volatileDomain(forName: UserDefaults.argumentDomain)
    var syntheticPreferences = preferences
    syntheticPreferences["toolbarButtonsHidden"] = [String]()
    syntheticPreferences["toolbarButtonOrder"] = [String]()
    UserDefaults.standard.setVolatileDomain(syntheticPreferences, forName: UserDefaults.argumentDomain)
    defer { UserDefaults.standard.setVolatileDomain(preferences, forName: UserDefaults.argumentDomain) }

    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    var evidence: [[String: Any]] = []
    var failures: [String] = []
    func require(_ condition: Bool, _ message: String) {
        if !condition { failures.append(message) }
    }
    let row = SessionListRowCell(frame: .zero)
    for width: CGFloat in [152, 380, 220] {
        for (name, unread) in [("工作树与环境管理", false), (String(repeating: "长会话标题", count: 8), true), ("短", false)] {
            row.frame = NSRect(x: 0, y: 0, width: width, height: unread ? 44 : 29)
            row.configure(.init(title: name, subtitle: unread ? "测试设备" : nil, sourceName: nil,
                                unread: unread, failed: false, activity: .init(), request: nil, requestRunning: false,
                                fork: nil, searchActive: false, canMarkRead: unread, canArchive: true),
                          id: .init(section: "test", conversation: name), toggle: {}, read: {}, archive: {})
            row.layoutSubtreeIfNeeded()
            require(!descendants(row).contains { $0 is NSButton && !$0.isHiddenOrHasHiddenAncestor },
                    "行复用时不应保留旧会话的悬停操作")
            row.setHovered(true)
            row.layoutSubtreeIfNeeded()
            let contents = descendants(row).filter { !$0.isHiddenOrHasHiddenAncestor }
            let buttons = contents.compactMap { $0 as? NSButton }.map { $0.convert($0.bounds, to: row) }.sorted { $0.minX < $1.minX }
            let title = contents.compactMap { $0 as? NSTextField }.first { $0.stringValue == name }!
            let text = title.convert(title.bounds, to: row)
            require(buttons.count == (unread ? 2 : 1) && text.width > 0 && text.maxX <= buttons[0].minX
                    && buttons.last!.maxX == width, "悬停操作必须靠右且不遮住标题：\(width) \(text) \(buttons)")
        }
    }
    for dark in [false, true] {
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)!
        NSApp.appearance = appearance
        for width: CGFloat in [240, 420] {
            let device = DeviceStore.preview()
            device.setBackgroundAdmissionActivity(running: ["sample-2"])
            let model = ConversationWindowModel(application: device, kind: .workspace)
            let content = ToolContentFactory.make(.list, window: model, presentation: .detached) as! SessionListViewController
            let size = NSSize(width: width, height: 500)
            let host = content.view
            host.frame = NSRect(origin: .zero, size: size)
            host.appearance = appearance
            let canvas = SidebarCheckCanvas(frame: host.frame)
            canvas.appearance = appearance
            canvas.addSubview(host)
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.15))
            host.layoutSubtreeIfNeeded()
            precondition(host.window == nil && model.window == nil && NSApp.windows.isEmpty && !NSApp.isActive,
                         "生产列表离屏布局不得隐式创建窗口")
            let native = descendants(host)
            let searchFields = native.compactMap { $0 as? NSSearchField }.filter { !$0.isHiddenOrHasHiddenAncestor }
            let buttons = native.compactMap { $0 as? NSButton }.filter { !$0.isHiddenOrHasHiddenAncestor }
            let segmented = native.compactMap { $0 as? NSSegmentedControl }.filter { !$0.isHiddenOrHasHiddenAncestor }
            func label(_ button: NSButton) -> String {
                [button.title, button.accessibilityLabel() ?? "", button.toolTip ?? ""].joined(separator: " | ")
            }
            func top(_ view: NSView) -> CGFloat {
                let rect = host.convert(view.bounds, from: view)
                return host.isFlipped ? rect.minY : host.bounds.height - rect.maxY
            }
            let headerHeightLimit: CGFloat = 40
            let headerButtons = buttons.filter { top($0) >= -1 && top($0) < headerHeightLimit }
            let headerPopups = headerButtons.filter { $0 === content.header.filter }
            let headerPlainButtons = headerButtons.filter { $0 === content.header.newConversation }
            func frameRecord(_ view: NSView) -> [String: Any] {
                let rect = host.convert(view.bounds, from: view)
                return ["x": rect.minX, "top": top(view), "width": rect.width, "height": rect.height]
            }
            let records = buttons.map { button -> [String: Any] in
                var record = frameRecord(button)
                record["type"] = String(describing: type(of: button))
                record["label"] = label(button)
                return record
            }
            let name = "sidebar-window-content-\(dark ? "dark" : "light")-\(Int(width))"
            let item: [String: Any] = ["case": name, "width": width, "searchFields": searchFields.count,
                "headerPopups": headerPopups.count, "headerPlainButtons": headerPlainButtons.count,
                "searchFieldFrames": searchFields.map(frameRecord), "buttons": records, "segmentedControls": segmented.count,
                "windows": NSApp.windows.count, "scope": "header-layout-only",
                "actionLabels": headerButtons.map(label), "listRows": content.tableView.numberOfRows,
                "semanticEvidence": "real-app AX and interactions are verified separately"]
            evidence.append(item)
            try! JSONSerialization.data(withJSONObject: evidence, options: [.prettyPrinted, .sortedKeys])
                .write(to: home.appendingPathComponent("sidebar-check.json"))
            guard let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds) else { fatalError("无法绘制列表顶部布局") }
            appearance.performAsCurrentDrawingAppearance { canvas.cacheDisplay(in: canvas.bounds, to: bitmap) }
            try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent(name + ".png"))
            require(headerButtons.count == 2 && headerPopups.count == 1 && headerPlainButtons.count == 1,
                    "顶部原生控件类型与数量：\(item)")
            require(searchFields.count == 1, "列表在任何位置都有且只有自己的搜索框：\(item)")
            require(segmented.isEmpty, "列表顶部显示搜索、筛选和新建：\(item)")
            let headerControls: [NSView] = searchFields.map { $0 as NSView } + headerButtons.map { $0 as NSView }
            for control in headerControls {
                let rect = host.convert(control.bounds, from: control)
                require(rect.width > 0 && rect.height > 0 && rect.minX >= 0 && rect.maxX <= width
                    && top(control) >= 0 && top(control) + rect.height <= headerHeightLimit,
                        "顶部控件应完整显示在紧凑的单行内：\(item)")
            }
            if let search = searchFields.first {
                let searchRect = host.convert(search.bounds, from: search)
                let searchCenter = top(search) + searchRect.height / 2
                require(headerButtons.allSatisfy {
                    let rect = host.convert($0.bounds, from: $0)
                    return abs(top($0) + rect.height / 2 - searchCenter) <= 4
                }, "搜索框和两个按钮应上下对齐：\(item)")
                if let filter = headerPopups.first, let new = headerPlainButtons.first {
                    let filterRect = host.convert(filter.bounds, from: filter)
                    let newRect = host.convert(new.bounds, from: new)
                    require(searchRect.maxX <= filterRect.minX && filterRect.maxX <= newRect.minX,
                            "顶部应依次显示搜索框、筛选和新建，控件之间互不重叠：\(item)")
                }
            }
            model.list.close()
            model.focused.store.close()
        }
    }
    precondition(NSApp.windows.isEmpty && !NSApp.isActive)
    try! failures.joined(separator: "\n").write(to: home.appendingPathComponent("sidebar-failures.txt"), atomically: true, encoding: .utf8)
    precondition(failures.isEmpty, "列表离屏检查失败：\(failures.joined(separator: "\n"))")
    FileHandle.standardError.write(Data("PASS sidebar layout-only: 4 unwindowed detached list header captures (light/dark at 240/420); aligned search/project scope/filter/new in one row; zero windows/models. Native buttons expose their labels; this check exercises geometry without opening a window.\n".utf8))
}
#endif
