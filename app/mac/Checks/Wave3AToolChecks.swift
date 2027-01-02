#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func wave3AToolChecks() -> Never {
    precondition(Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true)
    precondition(NSApp.activationPolicy() == .prohibited)
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    guard let path = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"], path.hasPrefix("/tmp/") else {
        fatalError("工具检查需要独立临时目录")
    }
    let output = URL(fileURLWithPath: path, isDirectory: true)
    let device = DeviceStore.preview()
    let model = ConversationWindowModel(application: device, kind: .workspace)
    model.start(.open(WindowSeed(conversationID: "sample-0")))
    let tab = model.focused
    tab.store.selectConversation(id: "sample-0")

    func safe() {
        precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive)
        let active = NSApp.windows.filter { $0.isVisible || $0.isKeyWindow || $0.isMainWindow }
        precondition(active.isEmpty, "离屏检查出现可见或活动窗口：\(active.map { "\(type(of: $0)) \($0.title)" })")
        precondition(NSWorkspace.shared.frontmostApplication?.processIdentifier == front)
    }

    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.10)) }
    func descendants(_ root: NSView) -> [NSView] { [root] + root.subviews.flatMap(descendants) }
    func button(_ title: String, in view: NSViewController) -> NSButton? {
        descendants(view.view).compactMap { $0 as? NSButton }.first { $0.title == title }
    }

    func render(_ name: String, _ controller: NSViewController, width: CGFloat, height: CGFloat,
                prepare: () -> Void = {}) {
        let initialAppearance = NSApp.appearance
        defer { NSApp.appearance = initialAppearance }
        NSApp.appearance = NSAppearance(named: .aqua)
        let bounds = NSRect(x: 0, y: 0, width: width, height: height)
        let window = NSWindow(contentRect: bounds, styleMask: .borderless, backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        let canvas = EnvironmentSurface(frame: bounds)
        window.contentView = canvas
        let view = controller.view
        if controller is PaletteController {
            let panel = NSView(frame: NSRect(x: 12, y: 12, width: width - 24, height: height - 24))
            canvas.addSubview(panel)
            view.translatesAutoresizingMaskIntoConstraints = false
            panel.addSubview(view)
            NSLayoutConstraint.activate([
                view.leadingAnchor.constraint(equalTo: panel.leadingAnchor),
                view.trailingAnchor.constraint(equalTo: panel.trailingAnchor),
                view.topAnchor.constraint(equalTo: panel.topAnchor),
            ])
        } else {
            canvas.fill(with: view)
        }
        canvas.layoutSubtreeIfNeeded()
        settle()
        prepare()
        canvas.layoutSubtreeIfNeeded()
        settle()
        canvas.layoutSubtreeIfNeeded()
        safe()
        let appearances: [(String, NSAppearance.Name)] = [("", .aqua), ("-dark", .darkAqua)]
        for (suffix, appearance) in appearances {
            let theme = NSAppearance(named: appearance)
            NSApp.appearance = theme
            window.appearance = theme
            canvas.appearance = theme
            // Sidebar material and its foreground can change on different passes.
            settle()
            canvas.layoutSubtreeIfNeeded()
            canvas.needsDisplay = true
            guard let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds) else { fatalError("无法为 \(name) 创建位图") }
            canvas.effectiveAppearance.performAsCurrentDrawingAppearance {
                canvas.cacheDisplay(in: canvas.bounds, to: bitmap)
            }
            try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent(name + suffix + ".png"))
            if controller is ResourceLibraryWindowController {
                for id in ["library-git", "library-native"] {
                    guard let button = nativeCheckControl(canvas, id, as: NSButton.self),
                          SidebarSymbolMetrics(button, in: canvas, snapshot: bitmap) != nil
                    else { fatalError("\(name)\(suffix) 整窗截图中侧栏图标或标题无法从背景分辨：\(id)") }
                }
            }
        }
        window.contentView = nil
        window.close()
        safe()
        print("PASS offscreen \(name)")
    }

    let palette = PaletteController(window: model, mode: .commands)
    render("command-palette", palette, width: 600, height: 475)

    var alignmentFailures: [String] = []
    func checkAlignment(_ valid: Bool, _ message: String = "", line: Int = #line) {
        if !valid { alignmentFailures.append("工具列表布局检查失败，行 \(line) \(message)") }
    }

    func firstBaseline(_ view: NSView, in table: ToolTable) -> CGFloat {
        let rect = view.convert(view.bounds, to: table)
        return rect.minY + view.alignmentRectInsets.top + view.firstBaselineOffsetFromTop
    }

    let sample = ToolTable(label: "工具列表")
    sample.reservesCheckmark = true
    sample.apply([
        .init(id: "a", title: "任务 A", detail: "第一台设备", trailing: "执行中", symbol: "checkmark"),
        .init(id: "b", title: "较长的任务标题需要截断且保留右侧状态", detail: "第二台设备", trailing: "已排队"),
        .init(id: "c", title: "任务 C", trailing: "已完成"),
    ])
    let host = NSViewController()
    host.view = sample.scrollHost()
    render("tool-row-alignment", host, width: 248, height: 148) {
        @MainActor func rect(_ v: NSView) -> NSRect { v.convert(v.bounds, to: sample) }
        var origin: CGFloat?
        for i in sample.rows.indices {
            let cell = sample.view(atColumn: 0, row: i, makeIfNecessary: true) as! NSTableCellView
            let title = cell.textField!
            let trailing = descendants(cell).compactMap { $0 as? NSTextField }.first { $0.stringValue == sample.rows[i].trailing }!
            checkAlignment(rect(title).minX == (origin ?? rect(title).minX))
            origin = rect(title).minX
            let baseline = firstBaseline(title, in: sample)
            checkAlignment(abs(rect(trailing).midY - rect(cell).midY) <= 1 && rect(title).maxX <= rect(trailing).minX,
                           "右侧状态须随整行居中，长标题不能盖住状态")
            checkAlignment(rect(trailing).maxX >= rect(cell).maxX - 2 && (i != 1 || rect(title).width > 60))
            if let image = cell.subviews.first(where: { $0 is NSImageView }) {
                checkAlignment(abs(firstBaseline(image, in: sample) - baseline) <= 1)
            }
        }
    }

    let categories = ResourceLibraryWindowController.categoryTable()
    let counts = [1, 8, 11, 88, 123].compactMap {
        ResourceLibraryWindowController.categoryCount(total: $0, attention: 0)
    } + [ResourceLibraryWindowController.categoryCount(total: 150, attention: 123)!]
    checkAlignment(counts.count == 6 && counts.last?.hasSuffix("123") == true, "待处理数也应在尾缘")
    categories.apply(counts.map {
        .init(id: $0, title: $0 == "123" ? "标题需要截断的资源类别" : "资源", trailing: $0, symbol: "folder")
    })
    let sidebar = NSViewController()
    sidebar.view = categories.scrollHost()
    render("sidebar-counts", sidebar, width: 185, height: 210) {
        var end: CGFloat?
        var widths: [Int: CGFloat] = [:]
        for (index, text) in counts.enumerated() {
            let cell = categories.view(atColumn: 0, row: index, makeIfNecessary: true) as! NSTableCellView
            let label = descendants(cell).compactMap { $0 as? NSTextField }.first { $0.stringValue == text }!
            let frame = label.convert(label.bounds, to: categories)
            let width = (text as NSString).size(withAttributes: [.font: label.font!]).width
            checkAlignment(abs((widths[text.count] ?? width) - width) < 0.1, "同位计数应使用等宽数字")
            checkAlignment(frame.width >= width && abs((end ?? frame.maxX) - frame.maxX) < 0.5,
                           "不同位数的计数应完整显示且尾缘对齐")
            widths[text.count] = width
            end = frame.maxX
        }
    }

    let file = ChangedFileCell(file: ChangedFile(path: "app/mac/Conversation/ChangeReview.swift", kind: .modified,
        staged: false, unstaged: true, additions: 128, deletions: 17, binary: false))
    let change = NSViewController()
    change.view = NSView()
    ToolUI.pin(file, in: change.view, inset: 16)
    render("changed-file-alignment", change, width: 272, height: 66) {
        let labels = descendants(file).compactMap { $0 as? NSTextField }
        let firstLine = labels.filter { !$0.stringValue.contains("/") }
        let baselines = firstLine.map { $0.convert($0.bounds, to: file).maxY - $0.firstBaselineOffsetFromTop }
        let removed = firstLine.first { $0.stringValue == "−17" }!
        checkAlignment(abs(removed.convert(removed.bounds, to: file).maxX - file.bounds.width) <= 2)
        checkAlignment(firstLine.count == 4 && baselines.max()! - baselines.min()! <= 1)
    }

    let resolution = AgentURIResolution(matches: [
        .init(id: "one", title: "项目会话", updatedAtUnixMs: nil, runtimeID: "A", cwd: "/example/project"),
        .init(id: "two", title: "同名会话", updatedAtUnixMs: nil, runtimeID: "B", cwd: nil),
    ])
    let matches = AgentURIViewController(resolution: resolution, device: device) { _ in }
    render("conversation-matches", matches, width: 520, height: matches.view.fittingSize.height) {
        let table = descendants(matches.view).compactMap { $0 as? NSTableView }.first!
        let end = table.rect(ofRow: 1)
        checkAlignment(end.height < table.rect(ofRow: 0).height && abs((table.enclosingScrollView?.contentSize.height ?? 0) - end.maxY) <= 3)
    }

    let multiline = ToolTable(label: "工具列表")
    multiline.titleLines = 3
    multiline.usesAutomaticRowHeights = true
    multiline.rowHeight = 30
    multiline.apply([.init(id: "short", title: "一行", symbol: "checkmark"),
                     .init(id: "long", title: String(repeating: "这是需要折行显示的长消息", count: 6), symbol: "checkmark")])
    let preview = NSViewController()
    preview.view = multiline.scrollHost()
    render("tool-table-wrapping", preview, width: 230, height: 150) {
        for row in multiline.rows.indices {
            let cell = multiline.view(atColumn: 0, row: row, makeIfNecessary: true) as! NSTableCellView
            let icon = cell.subviews.compactMap { $0 as? NSImageView }.first!
            let delta = firstBaseline(icon, in: multiline) - firstBaseline(cell.textField!, in: multiline)
            checkAlignment(abs(delta) <= 1, "工具图标须跟随标题首行，偏差 \(delta) pt")
        }
        let short = multiline.rect(ofRow: 0).height
        let long = multiline.rect(ofRow: 1).height
        checkAlignment(short <= 34 && long > short + 20 && long <= 68, "多行工具列表行高不合适 \(short), \(long)")
    }

    let outline = ToolContentFactory.make(.outline, window: model, presentation: .popover)
    render("outline", outline, width: 360, height: 380) {
        let table = descendants(outline.view).compactMap { $0 as? ToolTable }.first!
        precondition(table.rows.map(\.id) == tab.store.transcript.userRows.map(\.id) && !table.rows.isEmpty)
        precondition(table.titleLines == 1 && table.rows[0].title == tab.store.transcript.userRows[0].message.text)
        precondition(table.singleClickActivates && table.returnActivates && button(L10n.text("前往"), in: outline) == nil)
        precondition(!descendants(outline.view).contains { $0.identifier?.rawValue == "tool-popover-subject" })
        let total = L10n.text("{value} 条用户消息", table.rows.count)
        precondition(!descendants(outline.view).compactMap { $0 as? NSTextField }.contains { $0.stringValue == total })
        table.selectRowIndexes([0], byExtendingSelection: false)
        table.keyDown(with: listCheckKey(table.window!, code: 36, text: "\r"))
        precondition(tab.outlineNavigation?.id == table.rows[0].id, "去掉底栏后回车仍能跳转到选中消息")
    }

    checkDockOutlineCount(model, tab: tab)

    var opened: [LinkedConversationOpening?] = []
    var previewed: [String] = []
    let linkedStore = ConversationStore(device: device)
    var parent = device.previewSnapshots["sample-0"]!
    parent.subAgents = [.init(conversationId: "synthetic-pi-child", title: "Pi advisor", failed: false)]
    linkedStore.checkAccess.isDraft = false
    linkedStore.checkAccess.apply(parent)
    let linked = LinkedAgentsController(store: linkedStore, preview: { id, _ in previewed.append(id) }) { _, opening in
        opened.append(opening)
    }
    _ = linked.view
    let started = Int64(Date().timeIntervalSince1970 * 1000) - 372_000
    linked.show(AgentRows(conversationId: linkedStore.loadedConversationID!, summary: "1 个等待，1 个运行", rows: [
        AgentRow(conversationId: "synthetic-waiting", relation: .subAgent, name: "检查 Android 截图", status: .waiting,
                 detail: "等你批准：运行 adb screenrecord", hint: nil, startedAtUnixMs: started, durationLabel: nil, tokensLabel: "31k"),
        AgentRow(conversationId: "synthetic-running", relation: .subAgent, name: "收口列表修复", status: .running,
                 detail: "编辑 SessionListSnapshot.swift", hint: nil, startedAtUnixMs: started, durationLabel: nil, tokensLabel: "182k"),
        AgentRow(conversationId: "synthetic-unknown", relation: .collaborator, name: "读取历史", status: .unknown,
                 detail: "状态未知", hint: nil, startedAtUnixMs: nil, durationLabel: nil, tokensLabel: "—"),
        AgentRow(conversationId: "synthetic-cancelled", relation: .subAgent, name: "检查日志", status: .cancelled,
                 detail: "已停止", hint: nil, startedAtUnixMs: nil, durationLabel: "0:28", tokensLabel: "—"),
        AgentRow(conversationId: "synthetic-pi-child", relation: .subAgent, name: "Pi advisor", status: .completed,
                 detail: "完成。", hint: nil, startedAtUnixMs: nil, durationLabel: "4:12", tokensLabel: "—"),
        AgentRow(conversationId: "synthetic-failed", relation: .subAgent, name: "核对存储模块", status: .failed,
                 detail: "失败：Claude AI usage limit reached", hint: nil, startedAtUnixMs: nil, durationLabel: "0:48", tokensLabel: "—"),
    ]))
    render("linked-agents", linked, width: 360, height: 380) {
        let table = descendants(linked.view).compactMap { $0 as? ToolTable }.first!
        precondition(table.rows.contains { $0.disclosed == false } && !table.rows.contains { $0.id == "synthetic-pi-child" },
                     "已结束默认收起")
        precondition(table.rows.contains { $0.id == "synthetic-unknown" } &&
                     !table.rows.contains { $0.id == "synthetic-cancelled" },
                     "状态未知的代理保留在列表，已停止的代理归入已结束")
        let disclosure = descendants(table).compactMap { $0 as? DisclosureRow }.first {
            $0.accessibilityIdentifier() == "tool-table-disclosure"
        }!
        let window = table.window!
        SettingsRedesignCheck.capture(window, to: output, as: "tool-disclosure-collapsed")
        disclosure.setHoveredForCheck(true)
        SettingsRedesignCheck.capture(window, to: output, as: "tool-disclosure-hover")
        disclosure.setHoveredForCheck(false)
        precondition(window.makeFirstResponder(disclosure), "工具表格折叠行应可获得键盘焦点")
        SettingsRedesignCheck.capture(window, to: output, as: "tool-disclosure-focus")
        disclosure.performClick(nil)
        settle()
        precondition(table.rows.contains { $0.disclosed == true } && table.rows.contains { $0.id == "synthetic-pi-child" })
        precondition(table.rows.contains { $0.id == "synthetic-cancelled" })
        window.makeFirstResponder(nil)
        SettingsRedesignCheck.capture(window, to: output, as: "tool-disclosure-expanded")
        let menu = table.contextMenu?("synthetic-pi-child")
        precondition(menu?.items.count == 4)
        for index in 0..<4 { menu?.performActionForItem(at: index) }
        precondition(opened == [.currentTab, .newTab, .newWindow] && previewed == ["synthetic-pi-child"],
                     "右键的弹窗打开应走预览")
        let child = table.rows.firstIndex { $0.id == "synthetic-pi-child" }!
        table.selectRowIndexes(IndexSet(integer: child), byExtendingSelection: false)
        let enter = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                      windowNumber: table.window!.windowNumber, context: nil, characters: "\r",
                                      charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)!
        table.keyDown(with: enter)
        precondition(opened.count == 4 && opened[3] == nil, "协作 Agent 表格的 Return 应使用默认打开方式")
        let space = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                     windowNumber: table.window!.windowNumber, context: nil, characters: " ",
                                     charactersIgnoringModifiers: " ", isARepeat: false, keyCode: 49)!
        table.keyDown(with: space)
        precondition(previewed.count == 2 && previewed[1] == "synthetic-pi-child", "空格应预览选中的 Agent")
        let section = table.rows.firstIndex { $0.disclosed != nil }!
        table.selectRowIndexes(IndexSet(integer: section), byExtendingSelection: false)
        table.keyDown(with: space)
        precondition(previewed.count == 2 && opened.count == 4, "分区行按空格不动作")
    }

    func checkCopyColumn(in root: NSView) {
        let buttons = descendants(root).compactMap { $0 as? NSButton }
        let centers = ["复制问题编号", "复制操作编号"].map { label in
            let button = buttons.first { $0.accessibilityLabel() == label }!
            precondition(button.toolTip == label && button.imagePosition == .imageOnly && button.image != nil)
            return button.convert(button.bounds, to: root).midX
        }
        precondition(abs(centers[0] - centers[1]) <= 1, "两个编号的复制按钮应在同一列：\(centers)")
    }

    let (problemDevice, problemTransport, journal, issue, local) = problemWindowFixture(output: output)
    func drainProblems() { drainProblemJournal(journal); settle() }
    let auxiliary = AuxiliaryWindows.shared
    auxiliary.start(store: problemDevice)
    let problemWindow = auxiliary.showProblems(selection: issue.id)!
    precondition(auxiliary.show(.problems) === problemWindow)
    let settings = auxiliary.showSettings()!
    for controller in [problemWindow, settings] {
        let behavior = controller.window!.collectionBehavior
        precondition(behavior.contains([.fullScreenAuxiliary, .moveToActiveSpace]) &&
                     behavior.isDisjoint(with: [.fullScreenNone, .fullScreenPrimary, .canJoinAllSpaces]))
    }
    settings.close()
    settle()
    let frame = problemWindow.window!.contentView!.superview!
    frame.layoutSubtreeIfNeeded()
    safe()
    let bitmap = frame.bitmapImageRepForCachingDisplay(in: frame.bounds)!
    frame.cacheDisplay(in: frame.bounds, to: bitmap)
    try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent("problems-window.png"))
    checkCopyColumn(in: frame)
    let tools = problemWindow.window!.toolbar!.items.compactMap { $0.view as? NSButton }
    precondition(tools.map { $0.accessibilityLabel() } == ["刷新轮次恢复", "清除所有问题记录…"])
    precondition(tools.allSatisfy { $0.imagePosition == .imageOnly && $0.image != nil && $0.toolTip != nil })
    let board = NSPasteboard(name: .init("local.velune.problem-check.\(UUID())"))
    let problems = ProblemsWindowController(model: problemDevice.mergedProblems, selection: auxiliary.problems, pasteboard: board)
    render("problems", problems, width: 760, height: 480) {
        let table = descendants(problems.view).compactMap { $0 as? ToolTable }.first!
        precondition(table.selection == [issue.id] && problemDevice.mergedProblems.unresolvedCount == 2)
        precondition(table.rows[0].footnote != table.rows[1].footnote, "同一分钟的重复记录应显示到秒")
        let cell = table.view(atColumn: 0, row: 0, makeIfNecessary: true) as! NSTableCellView
        let labels = descendants(cell).compactMap { $0 as? NSTextField }
        precondition(labels.count == 3 && labels.allSatisfy {
            let frame = $0.convert($0.bounds, to: cell)
            return frame.minY >= 0 && frame.maxY <= cell.bounds.height && frame.height < 22
        }, "多行诊断不能挤掉标题、时间或侵入相邻行")
        precondition(cell.toolTip?.contains(local.detail) == true, "完整诊断应保留换行")
        let menu = table.contextMenu!(local.id)!
        precondition(menu.item(withTitle: "复制操作编号") == nil)
        menu.performActionForItem(at: menu.indexOfItem(withTitle: "复制问题编号"))
        precondition(board.string(forType: .string) == local.id, "右键复制的目标应为点按的行")
        let open = descendants(problems.view).compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == "在独立窗口中打开" }!
        open.performClick(nil)
        let shown = ProblemDetailWindows.shared.windowsForCheck.first!
        precondition(ProblemDetailWindows.shared.problemForCheck(in: shown)?.id == issue.id)
    }
    render("problems-minimum", problems, width: 600, height: 320) {
        let table = descendants(problems.view).compactMap { $0 as? ToolTable }.first!
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        let actions = descendants(problems.view).compactMap { $0 as? NSButton }
        precondition(!actions.contains { $0.accessibilityLabel() == "复制操作编号" })
        board.clearContents()
        actions.first { $0.accessibilityLabel() == "复制问题编号" }!.performClick(nil)
        precondition(board.string(forType: .string) == local.id)
    }
    let entry = MergedProblem(store: problemDevice, device: "这台 Mac", problem: issue)
    ProblemDetailWindows.shared.present(entry)
    ProblemDetailWindows.shared.present(entry)
    precondition(ProblemDetailWindows.shared.windowsForCheck.count == 1)
    let detail = ProblemDetailWindows.shared.windowsForCheck[0]
    try! ProblemDetailWindows.shared.renderForCheck(detail, to: output.appendingPathComponent("problem-detail.png"))
    checkCopyColumn(in: detail.contentView!)
    precondition(detail.contentView!.bounds.height < 420, "短说明首次打开应按内容缩短窗口")
    let texts = descendants(detail.contentView!).compactMap { $0 as? NSTextField }.map(\.stringValue)
    precondition(texts.first { $0 == issue.title } != nil && texts.contains(issue.explanation!), "详情应显示核心给出的标题和说明：\(texts)")
    precondition(descendants(detail.contentView!).contains { ($0 as? NSButton)?.title == "重新读取会话列表" }, "核心给出的重试应落到会话列表重读")
    let message = descendants(detail.contentView!).compactMap { $0 as? NSTextField }.first { $0.stringValue == issue.detail }!
    precondition(message.bounds.width >= detail.contentView!.bounds.width - 48 && message.isSelectable,
                 "短说明应使用详情窗的可读宽度并允许选择文字")
    detail.close()

    let short = ProblemDetailController(entry: entry, pasteboard: board)
    render("problem-short", short, width: 320, height: 370)
    let number = descendants(short.view).compactMap { $0 as? NSTextField }.first { $0.stringValue == issue.operationID }!
    precondition(number.isSelectable && number.bounds.height < 22, "窄栏应能单行显示示例编号：\(number.frame)")
    precondition(!descendants(short.view).contains { $0 is ToolTextView }, "短说明不应占用日志框")
    precondition(issue.diagnosticText.contains("问题编号：" + issue.id)
                 && issue.diagnosticText.contains("操作编号：" + issue.operationID!)
                 && issue.diagnosticText.contains(issue.detail)
                 && issue.diagnosticText.contains("来源：" + issue.source)
                 && issue.diagnosticText.contains("类别：" + String(describing: issue.failureClass!))
                 && issue.diagnosticText.contains("代码：" + issue.code!)
                 && issue.diagnosticText.contains("阶段：" + issue.phase!))
    short.view.layoutSubtreeIfNeeded()
    checkCopyColumn(in: short.view)
    for (label, expected) in [("复制问题编号", issue.id), ("复制操作编号", issue.operationID!),
                              ("复制诊断", "设备：这台 Mac\n" + issue.diagnosticText)] {
        let action = descendants(short.view).compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == label || $0.title == label }!
        let before = action.convert(action.bounds, to: short.view)
        let image = action.image
        action.performClick(nil)
        short.view.layoutSubtreeIfNeeded()
        precondition(board.string(forType: .string) == expected, "复制内容不匹配：\(label)")
        let after = action.convert(action.bounds, to: short.view)
        precondition(before == after, "复制反馈不应移动按钮：\(label) \(before) -> \(after)")
        if label == "复制诊断" {
            precondition(action.title == "已复制")
        } else {
            precondition(action.image != nil && action.image !== image)
        }
    }
    board.releaseGlobally()
    button("清除此记录", in: problems)!.performClick(nil)
    drainProblems()
    precondition(problemDevice.problems.map(\.id) == [issue.id] && problemDevice.mergedProblems.unresolvedCount == 1)
    let recovery = problemWorkForCheck(problemTransport)
    let recoveryEvent = ProblemEvent.recovered(activityId: issue.activityKey!, throughAttempt: recovery.attempt, occurredAtUnixMs: ProblemWork.now)
    journal.update({ try $0.applyProblemEvent(scope: $1, event: recoveryEvent) })
    drainProblems()
    precondition(problemDevice.mergedProblems.unresolvedCount == 0 && tools.last!.isEnabled, "已恢复记录仍可清除")
    problemDevice.problemLog.clearProblems()
    drainProblems()
    precondition(!tools.last!.isEnabled && tools.last!.toolTip == "没有可清除的问题记录。")
    print("PASS problem record and operation IDs, private pasteboard, context row, native toolbar and independent detail")
    var resolved = issue
    resolved.status = .recovered
    resolved.resolvedAt = issue.occurredAt.addingTimeInterval(60)
    let recovered = ProblemDetailController(entry: MergedProblem(store: problemDevice, device: entry.device, problem: resolved))
    render("problem-recovered", recovered, width: 440, height: 300)

    let picker = ScheduledConversationPicker(store: device, dismiss: {}) { _ in
        preconditionFailure("搜索中不能提交上一次选择的会话")
    }
    let pickerViews = descendants(picker.view)
    let search = pickerViews.compactMap { $0 as? NSSearchField }.first!
    let conversations = pickerViews.compactMap { $0 as? ToolTable }.first!
    let confirm = button("选择", in: picker)!
    precondition(!confirm.isEnabled && conversations.numberOfRows > 0)
    conversations.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
    precondition(confirm.isEnabled)
    search.stringValue = "different-query"
    picker.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
    precondition(!confirm.isEnabled && conversations.selection.isEmpty && conversations.numberOfRows == 0,
                 "检索新条件时不能沿用旧结果或选择")
    search.stringValue = ""
    picker.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
    precondition(!confirm.isEnabled && conversations.numberOfRows > 0, "清除搜索应恢复会话列表且不擅自选择")

    let scheduledModel = ScheduledTasksModel(store: device)
    let runtime = device.enabledRuntimeInstances.first!.id
    let task = ScheduledTask(id: "synthetic-daily", revision: 1, name: "每日检查构建结果", prompt: "汇总工作树中的构建结果，列出需要后续处理的失败。",
                             rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=0", timeZone: "Asia/Hong_Kong",
                             status: .active, target: .newConversation(runtimeId: runtime, workingDirectories: ["/synthetic/velune"], worktree: false),
                             model: nil, effort: nil, permissionMode: nil, notifyOnlyFailures: true,
                             nextRunAtUnixMs: 1_798_333_200_000, source: nil, issue: nil)
    let run = ScheduledRun(id: "synthetic-run", taskId: task.id, definitionRevision: task.revision,
                           dueAtUnixMs: 1_798_246_800_000, phase: .completed, turnOutcome: nil, cwd: "/synthetic/velune",
                           runtimeId: runtime, conversationId: "sample-0", detail: nil)
    do {
        let history = ScheduledHistoryController(store: device, zone: task.timeZone)
        let host = AuxiliaryWindowController(kind: .scheduledTasks, content: history, onClose: {})
        history.apply([run])
        let table = nativeCheckViews(history.view).compactMap { $0 as? ToolTable }.first!
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        table.keyDown(with: listCheckKey(host.window!, code: 49, text: " "))
        precondition(host.previewModelForCheck?.sheetTab?.store.selectedConversationID == run.conversationId,
                     "Space must preview the selected run's conversation")
        host.previewModelForCheck?.closeSheet()
        host.window?.close()
    }
    var schedule = ScheduledTasksState(tasks: [task], runs: [run], importPreview: [], importIssues: [], schedulePreview: nil, availability: [])
    scheduledModel.apply(schedule, from: .list)
    var previewOnly = schedule
    previewOnly.tasks = []
    scheduledModel.apply(previewOnly, from: .previewImport(sourceDirectory: "/synthetic", runtimeId: runtime, timeZone: task.timeZone))
    precondition(scheduledModel.state?.tasks.first?.id == task.id, "导入预览不可替换正式任务列表")
    let scheduled = ScheduledTasksWindowController(store: device, model: scheduledModel)
    render("scheduled-tasks-offline", scheduled, width: 1040, height: 700)
    precondition(button("暂停", in: scheduled)?.isEnabled == true)
    func taskMenu(_ label: String) -> NSMenu {
        guard let control = nativeCheckViews(scheduled.view).compactMap({ $0 as? NSPopUpButton }).first(where: {
            $0.accessibilityLabel() == label && !$0.isHiddenOrHasHiddenAncestor && $0.isEnabled
        }), let menu = control.menu else { preconditionFailure("应能从当前页面访问" + label) }
        return menu
    }
    let addMenu = taskMenu(L10n.text("添加定时任务"))
    precondition(addMenu.item(withTitle: L10n.text("新建任务") + "…") != nil &&
                 addMenu.item(withTitle: L10n.text("导入 ChatGPT 本地任务") + "…") != nil, "添加入口应能新建或导入任务")
    let nextRun = task.nextRunAtUnixMs!
    let following = [nextRun, nextRun + 86_400_000, nextRun + 172_800_000]
    let calendar = SchedulePreview(rrule: task.rrule, timeZone: task.timeZone,
                                   pattern: .daily(hour: 9, minute: 0), nextAtUnixMs: following)
    let overview = scheduled.children.compactMap { $0 as? ScheduledTaskOverview }.first!
    func visibleOverviewText(_ fragment: String) -> Bool {
        guard let current = scheduled.children.compactMap({ $0 as? ScheduledTaskOverview }).first else { return false }
        return nativeCheckViews(current.view).contains { ($0 as? NSTextField)?.stringValue.contains(fragment) == true && !$0.isHiddenOrHasHiddenAncestor }
    }
    render("scheduled-tasks", scheduled, width: 1040, height: 700) {
        overview.renderForCheck(calendar)
    }
    let followingDate = scheduleDate(following[1], zone: task.timeZone)
    precondition(visibleOverviewText(scheduleDate(following[0], zone: task.timeZone)) && !visibleOverviewText(followingDate),
                 "概览应显示下次执行，不应平铺后续执行时间")
    func disclosure(_ root: NSView, _ identifier: String) -> DisclosureRow {
        guard let header = nativeCheckControl(root, identifier, as: DisclosureRow.self) else { fatalError("缺少详情入口 " + identifier) }
        return header
    }
    let scheduleDetails = disclosure(scheduled.view, "schedule-details")
    let runs = disclosure(scheduled.view, "schedule-history")
    precondition(!scheduleDetails.isAccessibilityExpanded() && !runs.isAccessibilityExpanded())
    precondition((runs.accessibilityValue() as? String)?.contains(run.phase.title) == true, "最近运行应直接显示状态")
    render("scheduled-tasks-details", scheduled, width: 860, height: 620) {
        scheduleDetails.performClick(nil)
        runs.performClick(nil)
    }
    precondition(visibleOverviewText(task.rrule) && visibleOverviewText(followingDate), "展开后应看到原始规则和后续执行时间")
    precondition(descendants(scheduled.view).contains { ($0 as? ToolTable)?.accessibilityLabel() == "最近运行" && !$0.isHiddenOrHasHiddenAncestor })
    var updatedSchedule = schedule
    updatedSchedule.tasks[0].revision += 1
    updatedSchedule.tasks[0].prompt = task.prompt + "分别检查工作树里每个目标的编译、链接和测试日志，按失败时间列出各自的处理建议。\n记录各个步骤的耗时。"
    updatedSchedule.runs[0].phase = .failed
    updatedSchedule.runs[0].detail = "合成错误，目录已不存在。"
    var sibling = run
    sibling.id = "same-trigger"
    sibling.cwd = "/synthetic/other"
    updatedSchedule.runs.insert(sibling, at: 0)
    updatedSchedule.tasks[0].target = .newConversation(runtimeId: runtime, workingDirectories: ["/synthetic/other", "/synthetic/velune"], worktree: false)
    scheduledModel.apply(updatedSchedule, from: .list)
    settle()
    let history = disclosure(scheduled.view, "schedule-history")
    precondition(history.isAccessibilityExpanded(), "同一任务更新后应保留展开的运行记录")
    history.performClick(nil)
    precondition(history.toolTip?.contains("失败 1") == true && history.toolTip?.contains("已完成 1") == true,
                 "同一时间在多个目录运行时，完成记录不能遮住其他目录的失败")
    let prompt = disclosure(scheduled.view, "schedule-prompt")
    precondition(!prompt.isAccessibilityExpanded() && visibleOverviewText("合成错误，目录已不存在。"),
                 "长指令默认收起，最近失败仍要显示原因")
    render("scheduled-tasks-multiple", scheduled, width: 860, height: 610) {
        scheduled.children.compactMap { $0 as? ScheduledTaskOverview }.first?.renderForCheck(calendar)
        let label = nativeCheckViews(prompt).compactMap { $0 as? NSTextField }.first { $0.stringValue == "任务指令" }!
        precondition(label.frame.width >= label.attributedStringValue.size().width - 1, "过长的指令摘要不能挤掉展开行标题")
    }
    prompt.performClick(nil)
    settle()
    precondition(visibleOverviewText(updatedSchedule.tasks[0].prompt), "展开长指令时不得丢失文本")
    scheduledModel.apply(schedule, from: .list)
    settle()
    let tasksList = descendants(scheduled.view).compactMap { $0 as? ToolTable }.first { $0.accessibilityLabel() == "定时任务" }!
    let taskActions = taskMenu(L10n.text("任务操作"))
    precondition(taskActions.items.last?.title == L10n.text("删除…"), "删除与编辑应分开，删除在末尾")
    taskActions.performActionForItem(at: taskActions.indexOfItem(withTitle: L10n.text("编辑…")))
    let editor = scheduled.children.compactMap { $0 as? ScheduledTaskEditor }.first!
    render("scheduled-task-editor", scheduled, width: 1040, height: 700)
    let name = descendants(editor.view).compactMap { $0 as? ToolField }.first { $0.accessibilityLabel() == "任务名称" }!
    name.stringValue = "本地草稿"
    name.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: name))
    precondition(scheduled.hasUnsavedChanges && button("暂停当前计划", in: scheduled)?.isEnabled == true)
    var remote = task
    remote.revision = 2
    remote.prompt = "另一台设备的新指令"
    schedule.tasks = [remote]
    scheduledModel.apply(schedule, from: .list)
    settle()
    let pause = button("暂停当前计划", in: scheduled)
    precondition(pause?.isEnabled == false && pause?.toolTip?.contains("最新定义") == true)
    precondition(tasksList.contextMenu?(task.id)?.item(withTitle: "暂停")?.isEnabled == false)
    var paused = remote
    paused.revision = 3
    paused.status = .paused
    paused.nextRunAtUnixMs = nil
    schedule.tasks = [paused]
    scheduledModel.apply(schedule, from: .list)
    editor.applyStatusChange(from: remote, to: paused)
    settle()
    precondition(tasksList.contextMenu?(task.id)?.item(withTitle: "启用")?.isEnabled == false)
    precondition(editor.task.revision == 1 && editor.task.name == "本地草稿" && scheduled.hasUnsavedChanges)
    precondition(button("保存修改", in: scheduled)?.isEnabled == false &&
                 button("载入最新定义…", in: scheduled)?.isHidden == false, "远端暂停回执不能让旧稿越过冲突保护")

    var directPause = task
    directPause.revision = 2
    directPause.status = .paused
    directPause.nextRunAtUnixMs = nil
    let clean = ScheduledTaskEditor(task: task, store: device, changed: {})
    clean.applyStatusChange(from: task, to: directPause)
    precondition(clean.task == directPause && !clean.hasUnsavedChanges, "正常暂停更新下次运行时间，不生成虚假修改")
    let emptySchedule = ScheduledTasksWindowController(store: device, model: ScheduledTasksModel(store: device))
    render("scheduled-tasks-empty", emptySchedule, width: 760, height: 500) {
        precondition(descendants(emptySchedule.view).compactMap { $0 as? NSTextField }
            .contains { $0.stringValue.contains("Velune 运行时") && $0.stringValue.contains("不补跑") })
    }
    precondition(ScheduledZoneField.matchingZones(" york ") == ["America/New_York"])
    precondition(ScheduledZoneField.matchingZones("America/New_York").contains("UTC"))

    let catalog = ResourceLibraryModel(transport: nil)
    let navigator = ResourceLibraryNavigator()
    let selection = LibrarySelection.newResource(.userInstructions)
    navigator.selection = selection
    catalog.open(selection)
    catalog.drafts[selection]?.name = "代码审查"
    catalog.drafts[selection]?.body = "# 代码审查\n\n检查变更涉及的正常入口和错误恢复。\n列出复现条件及验证结果。"
    let library = ResourceLibraryWindowController(directory: NetworkEnvironments(local: device, hub: nil), navigator: navigator, library: catalog)
    render("resource-library", library, width: 1040, height: 680) {
        guard let search = descendants(library.view).compactMap({ $0 as? NSSearchField }).first else { fatalError("资源库缺少搜索") }
        let frame = library.view.convert(search.bounds, from: search)
        precondition(frame.width >= 120 && library.view.bounds.contains(frame), "内嵌资源库搜索框应可用：\(frame)，\(library.view.bounds)")
        let labels = descendants(library.view).compactMap { $0.isHiddenOrHasHiddenAncestor ? nil : ($0 as? NSTextField)?.stringValue }
        precondition(labels.contains("保存后可选择代理。") && !labels.contains("写入代理配置"), "新建草稿不能提示即将同步到代理")
    }
    let libraryWindow = AuxiliaryWindowController(kind: .resourceLibrary, content: library, onClose: {})
    let librarySplit = library.children.compactMap { $0 as? NSSplitViewController }.first!
    precondition(libraryWindow.window?.toolbar?.items.contains { $0.itemIdentifier == .toggleSidebar } == true)
    let libraryTools = libraryWindow.window!.toolbar!.items.compactMap(\.view)
    precondition(!libraryTools.contains { $0 is NSSearchField || $0 is NSPopUpButton || ($0 as? ToolButton)?.title.isEmpty == false },
                 "资源搜索应留在列表上方，窗口工具栏不应再有代理筛选或整排文字操作")
    let librarySearch = nativeCheckControl(library.view, "library-search", as: NSSearchField.self)!
    let listPane = librarySplit.splitViewItems[1].viewController.view
    precondition(librarySearch.isDescendant(of: listPane) && nativeCheckControl(listPane, "library-new", as: NSButton.self)?.image != nil)
    let find = NSMenuItem(title: "查找", action: nil, keyEquivalent: "")
    find.tag = NSTextFinder.Action.showFindInterface.rawValue
    library.performTextFinderAction(find)
    precondition(librarySearch.currentEditor() != nil, "查找命令应聚焦资源列表的搜索框")
    library.toggleCategories(nil)
    settle()
    precondition(librarySplit.splitViewItems[0].isCollapsed)
    let actions = library.actionMenu()
    for title in ["从代理导入…", "从 Git 仓库导入…", "会话资源…", "刷新资源库"] {
        precondition(actions.item(withTitle: title) != nil, "收起侧栏后仍应能使用 " + title)
    }
    library.toggleCategories(nil)
    settle()
    precondition(!librarySplit.splitViewItems[0].isCollapsed)
    libraryWindow.close()
    precondition(catalog.unsavedNames == ["代码审查"])
    navigator.kind = .mcpServers
    navigator.selection = .newResource(.mcpServers)
    catalog.open(.newResource(.mcpServers))
    catalog.invalidJSON[.newResource(.mcpServers)] = "{"
    precondition(catalog.isDirty(.newResource(.mcpServers)) && catalog.unsavedNames.contains("未命名"))
    catalog.revert(.newResource(.mcpServers))
    precondition(!catalog.isDirty(.newResource(.mcpServers)))

    do {
        func resourceHost(_ form: ResourceFormController) -> NSViewController {
            let host = NSViewController()
            host.view = NSView()
            host.addChild(form)
            ToolUI.pin(ResourceDetailController.detailScroll([form.view]), in: host.view)
            return host
        }
        func checkEditor(_ field: ResourceTextEditor, in host: NSViewController) {
            let visible = field.text.visibleRect
            let frame = host.view.convert(field.bounds, from: field)
            let size = host.view.bounds.size
            precondition(visible.height >= size.height * 0.5 && visible.width >= size.width * 0.6 &&
                         field.borderType != .noBorder && frame.minY > 0 && frame.maxY < size.height,
                         "正文应占满表单剩余空间、保留上下边距并显示输入边界，实际 \(visible)，位置 \(frame)，表单 \(size)")
        }
        for kind in [RuntimeResourceKind.commands, .skills, .mcpServers, .hooks, .pathRules, .outputStyles, .commandPolicies] {
            let value = TemplateDraft(kind: kind)
            let form = ResourceFormController(draft: value, editable: true, skillNames: [], models: [],
                                              invalidJSON: kind == .mcpServers ? value.mcpJSON : nil)
            let host = resourceHost(form)
            render("resource-\(kind)", host, width: 580, height: 585) {
                guard let field = nativeCheckViews(form.view).compactMap({ $0 as? ResourceTextEditor }).first else {
                    fatalError("未显示 \(kind) 主编辑器")
                }
                checkEditor(field, in: host)
            }
        }
        var hook = TemplateDraft(kind: .hooks)
        hook.name = "review"
        hook.hookMatcher = "Edit|Write"
        hook.body = "review"
        hook.timeout = "8"
        precondition(TemplateDraft(hook.template) == hook, "编辑后重新打开 Hook 应保留事件、工具条件、超时和命令")
        var draft = TemplateDraft(kind: .mcpServers)
        draft.name = "构建状态"
        draft.command = "build-status"
        draft.arguments = "--stdio"
        draft.cwd = "/synthetic/projects/velune"
        draft.timeout = "20"
        draft.pairs = [DraftKeyValue(key: "TOKEN", value: "synthetic-value")]
        let form = ResourceFormController(draft: draft, editable: true, skillNames: [], models: [], changed: { draft = $0 })
        let preview = resourceHost(form)
        render("resource-mcp-options", preview, width: 560, height: 430)
        let options = disclosure(form.view, "resource-mcp-options")
        precondition(!options.isAccessibilityExpanded() && !(options.toolTip ?? "").contains("synthetic-value"))
        render("resource-mcp-options-expanded", preview, width: 560, height: 430) {
            options.performClick(nil)
        }
        let raw = nativeCheckViews(form.view).compactMap { $0 as? NSSecureTextField }.first!
        precondition(raw.stringValue == "synthetic-value" && !raw.isHiddenOrHasHiddenAncestor)
        let field = nativeCheckViews(form.view).compactMap { $0 as? ToolField }.first { $0.stringValue == draft.cwd }!
        field.stringValue = "/synthetic/second/clone"
        field.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: field))
        options.performClick(nil)
        precondition(options.toolTip?.contains("…/clone") == true && !(options.toolTip ?? "").contains("synthetic-value"))
        options.performClick(nil)
        button("添加", in: form)?.performClick(nil)
        precondition(disclosure(form.view, "resource-mcp-options").isAccessibilityExpanded() && draft.pairs.count == 2)
        precondition(draft.pairs[0].value == "synthetic-value" && draft.cwd == "/synthetic/second/clone")
        var definition = TemplateDraft(kind: .nativeAgentDefinitions)
        let skills = ["项目规范", "日志阅读", "发布检查"]
        definition.skills = [skills[0]]
        let agent = ResourceFormController(draft: definition, editable: true, skillNames: skills, models: [], changed: { definition = $0 })
        let agentPreview = resourceHost(agent)
        render("resource-agent", agentPreview, width: 500, height: 463) {
            guard let body = nativeCheckViews(agent.view).compactMap({ $0 as? ResourceTextEditor })
                .first(where: { $0.text.accessibilityLabel() == "指令" }) else { fatalError("子代理指令不可见") }
            checkEditor(body, in: agentPreview)
        }
        let optionsRow = disclosure(agent.view, "resource-agent-options")
        precondition(!optionsRow.isAccessibilityExpanded() && optionsRow.toolTip == skills[0])
        render("resource-agent-options", agentPreview, width: 580, height: 640) {
            optionsRow.performClick(nil)
            settle()
            let tools = nativeCheckViews(agent.view).compactMap { $0 as? ToolField }.first { $0.accessibilityLabel() == "工具" }
            precondition((tools?.bounds.width ?? 0) > 190, "子代理的工具输入框应能完整显示分隔提示")
        }
        button(skills[2], in: agent)?.performClick(nil)
        optionsRow.performClick(nil)
        precondition(optionsRow.toolTip == "2 个技能" && definition.skills == [skills[0], skills[2]])
        let missing = ResourceFormController(draft: definition, editable: true, skillNames: [skills[0]], models: [])
        precondition(disclosure(missing.view, "resource-agent-options").isAccessibilityExpanded(),
                     "缺少已引用的技能时不能将问题藏在折叠项里")
        definition.modelSource = .velune
        definition.veluneModel = "removed"
        let removed = ResourceFormController(draft: definition, editable: true, skillNames: skills, models: [])
        precondition(disclosure(removed.view, "resource-agent-options").isAccessibilityExpanded(),
                     "模型已删除时应直接显示模型选择器")
    }

    do {
        let root = output.deletingLastPathComponent().appendingPathComponent("library-mcp")
        let native = root.appendingPathComponent("native")
        try FileManager.default.createDirectory(at: native, withIntermediateDirectories: true)
        let socket = root.appendingPathComponent("ipc/velune.sock").path
        let transport = Transport(stateDirectory: root.appendingPathComponent("host"), resourcesDirectory: Bundle.main.resourceURL!,
                                  enableLocalMCP: true, mcpSocket: socket)
        let agent = RuntimeInstance(enabled: true, id: "codex-library", name: "Codex", typeId: .codex166,
                                    gatewayId: try transport.list().gateways.first?.id ?? "default",
                                    settings: ["binary": "/usr/bin/true", "nodeBinary": "/usr/bin/true", "agentDir": native.path])
        _ = try transport.upsertRuntime(agent, execution: .init(transport: .local, home: .existing(path: root.path), remoteResourcesDirectory: nil))
        let host = DeviceStore(transport: transport)
        host.applyQuotaConfiguration(try transport.list())
        let catalog = ResourceLibraryModel.shared(for: host)
        let navigator = ResourceLibraryNavigator()
        navigator.kind = .mcpServers
        let panel = ResourceLibraryWindowController(directory: NetworkEnvironments(local: host, hub: nil), navigator: navigator, library: catalog)
        func until(_ message: String, _ predicate: () -> Bool) {
            let limit = Date().addingTimeInterval(8)
            while !predicate() && Date() < limit { settle() }
            precondition(predicate(), "\(message) \(catalog.failure ?? catalog.readFailure ?? "")")
        }
        let settings = AgentSettingsController(store: host)
        host.refreshExecutionCatalog()
        render("agent-velune-mcp", settings, width: 960, height: 710) {
            until("代理详情应有可用的 Velune MCP 开关") {
                settings.refresh(selecting: agent.id)
                return button("Velune MCP", in: settings)?.isEnabled == true
            }
            precondition(button("Velune MCP", in: settings)?.state == .off)
            button("Velune MCP", in: settings)?.performClick(nil)
            until("启用后应更新代理详情") {
                catalog.catalog.state(veluneMCPResourceID, agent.id) == .synced && button("Velune MCP", in: settings)?.state == .on
            }
            let other = ResourceLibraryModel.shared(for: .preview(peerID: "other-device"))
            precondition(!other.catalog.state(veluneMCPResourceID, agent.id).isEnabled)
        }
        render("resource-velune-mcp", panel, width: 1040, height: 680) {
            catalog.reload()
            until("内置 MCP 应出现在代理的资源库") { catalog.isLoaded }
            @MainActor func agentToggle() -> ToolToggle? {
                descendants(panel.view).compactMap { $0 as? ToolToggle }.first { $0.title == agent.name }
            }
            settle()
            let table = descendants(panel.view).compactMap { $0 as? ToolTable }.first { $0.rows.contains { $0.title == "Velune MCP" } }!
            panel.reveal(NetworkAgentID(peer: nil, id: agent.id))
            until("从代理进入空白资源库应定位到已启用的内置 MCP") {
                table.selectedRow >= 0 && table.rows[table.selectedRow].title == "Velune MCP" && agentToggle() != nil
            }
            let toggle = agentToggle()!
            precondition(toggle.isEnabled && toggle.state == .on)
            precondition(!descendants(panel.view).contains { $0.accessibilityLabel() == "MCP 声明 JSON" })
            let file = try! String(contentsOf: native.appendingPathComponent("config.toml"), encoding: .utf8)
            precondition(file.contains("velune_local") && file.contains(socket) && file.contains("Contents/Helpers/velune"))
        }
        drainProblemJournal(MacProblemJournal.shared(transport))
        _ = try problemWorkerResultForCheck { try transport.close(mode: .stoppingWork) }
    } catch { fatalError("内置 Velune MCP 资源库检查失败 \(error)") }

    let help = ShortcutHelpController(dismiss: {})
    render("shortcut-help", help, width: 560, height: 620)
    if let conversation = tab.store.loadedConversationID.flatMap(tab.store.conversation(id:)) {
        let rename = ConversationRenameController(store: tab.store, conversation: conversation, dismiss: {})
        render("conversation-rename", rename, width: 360, height: 130)
    }
    safe()
    precondition(alignmentFailures.isEmpty, alignmentFailures.joined(separator: "\n"))
    print("PASS Wave 3A native tool snapshots, problem window identity, removed-project rename guard and resource draft tracking")
    exit(0)
}
#endif
