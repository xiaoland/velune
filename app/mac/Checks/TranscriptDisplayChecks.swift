#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

@MainActor func appearanceZoomChecks(home: URL) -> Never {
    func require(_ condition: @autoclosure () -> Bool, _ message: @autoclosure () -> String) {
        guard condition() else {
            FileHandle.standardError.write(Data("FAIL appearance zoom: \(message())\n".utf8))
            exit(1)
        }
    }
    func safe() {
        require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && !NSRunningApplication.current.isActive,
                "缩放检查进程不得激活")
        require(NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow }, "缩放检查不得展示或聚焦窗口")
        require(NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier, "离屏缩放检查进程不得成为前台进程")
    }
    safe()

    let preferences = AppearancePreferences.shared
    let file = home.appendingPathComponent("mac-appearance.json")
    let oldValues = Data(#"{"ui":"large","messages":"small","code":"extraLarge","density":"compact","composerWidthRatio":0.65}"#.utf8)
    try! oldValues.write(to: file, options: .withoutOverwriting)
    var problems: [String] = []
    func reload() { preferences.load(home: home) { problems.append($0) } }
    reload()
    let baseline = preferences.values
    require(problems.isEmpty && baseline.zoomPercent == 100 && baseline.ui == .large && baseline.messages == .small
            && baseline.code == .extraLarge && baseline.density == .compact && baseline.composerWidthRatio == 0.65,
            "旧外观配置应默认 100%，并保留之前的字号、密度和宽度")
    let keys = KeyboardShortcutSettings.shared
    require(keys.shortcut(.zoomIn) == Shortcut("+") && keys.shortcut(.zoomOut) == Shortcut("-")
            && keys.shortcut(.resetZoom) == Shortcut("0", [.command, .option]) && keys.shortcut(.focusTranscript) == Shortcut("0"),
            "缩放默认键冲突或覆盖了转到消息")
    let equals = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
                                  windowNumber: 0, context: nil, characters: "=", charactersIgnoringModifiers: "=",
                                  isARepeat: false, keyCode: 24)!
    require(KeyRouter.routeZoomInAlias(equals) && preferences.values.zoomPercent == 110, "⌘= 必须执行默认放大")
    ShortcutCommand.zoomOut.performZoom()
    require(preferences.values == baseline, "缩小命令必须和放大使用同一个缩放状态")
    keys.set(Shortcut("="), for: .reload)
    require(!KeyRouter.routeZoomInAlias(equals) && preferences.values == baseline, "⌘= 应保留给用户已有的显式绑定")
    keys.reset(.reload)
    for expected in [110, 125, 150] {
        require(preferences.canAdjustZoom(by: 1), "应允许放大至 \(expected)%")
        preferences.adjustZoom(by: 1)
        require(preferences.values.zoomPercent == expected, "未放大到 \(expected)%")
    }
    require(!preferences.canAdjustZoom(by: 1), "达到上限后仍允许放大")
    preferences.adjustZoom(by: 1)
    require(preferences.values.zoomPercent == 150, "放大超出上限")
    let enlarged = preferences.values
    reload()
    require(problems.isEmpty && preferences.values == enlarged, "重新载入外观时丢失缩放档位")
    for expected in [125, 110, 100, 90, 80] {
        require(preferences.canAdjustZoom(by: -1), "应允许缩小至 \(expected)%")
        preferences.adjustZoom(by: -1)
        require(preferences.values.zoomPercent == expected, "未缩小到 \(expected)%")
    }
    require(!preferences.canAdjustZoom(by: -1), "达到下限后仍允许缩小")
    preferences.adjustZoom(by: -1)
    require(preferences.values.zoomPercent == 80, "缩小超出下限")
    preferences.resetZoom()
    require(preferences.values == baseline, "恢复缩放重置了独立外观偏好")
    reload()
    require(problems.isEmpty && preferences.values == baseline, "重新载入后未恢复 100% 和原外观偏好")

    let dark = CommandLine.arguments.contains("--appearance-zoom-dark")
    let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    NSApp.appearance = appearance
    func layout(_ view: NSView) {
        view.layoutSubtreeIfNeeded(); view.display()
        RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        view.layoutSubtreeIfNeeded(); view.display()
        safe()
    }
    func capture(_ view: NSView, as name: String) {
        guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { require(false, "无法绘制 \(name)"); return }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent(name + ".png"))
    }
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    func executionButton(_ identifier: String, in view: NSView) -> NSButton? {
        descendants(view).compactMap { $0 as? NSButton }
            .first { !$0.isHiddenOrHasHiddenAncestor && $0.accessibilityIdentifier() == identifier }
    }

    preferences.values = AppearanceValues()
    let device = DeviceStore.preview()
    let permission = PermissionMode(id: "ask", label: "请求审批", detail: "合成权限模式")
    var runtimeType = device.runtimeTypes[0]
    runtimeType.permissionModes = [permission]
    let listed = device.conversations.map { value in
        ListedConversation(conversation: .init(id: value.id, title: .native(value.title),
            updatedAtUnixMs: value.updatedAtUnixMs, createdAtUnixMs: value.createdAtUnixMs, runtimeId: value.runtimeID,
            cwd: value.cwd, canRename: true, canDelete: true, parentConversationId: nil, nativeReadState: nil,
            initiator: value.initiator),
            nativeId: value.id, agentsUri: nil, pinned: false, unread: false, archived: false,
            project: value.project, status: .read, moved: false, failed: false, group: value.group)
    }
    device.applyList(ConfigurationSnapshot(conversations: listed, conversationGroups: device.directory.groups,
        conversationProjects: [], workingDirectoryProjects: [:], showsArchived: false, historyFailures: [], gateways: [],
        runtimeInstances: device.runtimeInstances, runtimeTypes: [runtimeType], modelTemplates: [],
        conversationBrowserLimits: device.directory.limits, outlinePresentation: .popover, linkedConversationOpening: .currentTab,
        usageDisplay: .used, contextUsageDisplay: .used, conversationBrowserPreferences: ConversationBrowser().preferences,
        statusLine: [], providerImportTypes: [], protocols: device.protocols, selectedRuntimeInstanceId: device.selectedAgentID, runtimeAvailability: defaultRuntimeAvailability(device.runtimeInstances)))
    let code = "let scale = 1.25"
    if var sample = device.previewSnapshots["sample-0"] {
        let messages: [DeliveredMessage] = [
            .init(id: "zoom-input", role: .user, blocks: [.text(text: "请调整界面字号，并保留正在编辑的输入。")]),
            .init(id: "zoom-reply", role: .assistant, blocks: [.text(text: "消息、代码和控件的字号会随缩放一起调整。\n\n```swift\n\(code)\n```")]),
        ]
        sample.messages = messages
        sample.transcriptItems = messages.map { .message(id: $0.id, messageId: $0.id) }
        sample.transcriptMessageIdentities = messages.map { .init(id: $0.id, messageId: $0.id) }
        sample.transcriptTurns = []
        sample.transcriptOutline = []
        device.keepPreviewSnapshot(sample)
    }
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    let tab = workspace.focused
    tab.store.selectConversation(id: "sample-0")
    workspace.tools.move(.composer, to: .builtIn)
    let model = workspace.composer(for: tab)
    let selectionModel = ModelSelection.native(providerId: "sample", modelId: "sample-native")
    workspace.composerContext(for: tab).selectModel(selectionModel)
    workspace.composerContext(for: tab).selectEffort("high")
    let bar = ExecutionBarView()
    let (picker, _) = bar.checkPreparePickers()
    bar.update(context: workspace.composerContext(for: tab), window: workspace)
    guard let menu = picker.options()?.permissions(), let choice = menu.item(withTitle: permission.label), choice.isEnabled else {
        require(false, "执行选择器缺少可用的权限选项")
        exit(1)
    }
    menu.performActionForItem(at: menu.index(of: choice))
    bar.update(context: workspace.composerContext(for: tab), window: workspace)
    require(executionButton("composer-permissions", in: picker.view)?.title == permission.label, "选择器内应显示所选权限")
    let draft = "缩放时保留这段草稿"
    model.fillIfEmpty(draft, attachments: [])
    let size = NSSize(width: 920, height: 560)
    let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                             styleMask: [.titled], backing: .buffered, defer: true)
    window.appearance = appearance
    window.isRestorable = false
    workspace.tools.leftWidth = 232
    let shell = WorkspaceShell(window: window, model: workspace, previewEmpty: false)
    let host = shell.split.view
    composerCheckBackground(host)
    window.setContentSize(size)
    layout(host)
    guard let editor = descendants(host).compactMap({ $0 as? ComposerTextView }).first, let undo = editor.undoManager else {
        require(false, "未找到工作区原生编辑器和撤销记录")
        exit(1)
    }
    require(editor.string == draft, "工作区未显示草稿")
    undo.beginUndoGrouping()
    editor.insertText("和撤销记录", replacementRange: NSRange(location: (draft as NSString).length, length: 0))
    undo.endUndoGrouping()
    let typed = draft + "和撤销记录"
    let selection = NSRange(location: 2, length: 3)
    editor.setSelectedRange(selection)
    require(model.submission == typed && undo.canUndo, "原生编辑器未记录真实草稿修改")

    var measurements: [[String: Any]] = []
    func measure(_ percent: Int, name: String, wide: Bool = true) -> [CGFloat] {
        layout(host)
        require(preferences.values.zoomPercent == percent, "视图测量不在预期缩放档位")
        require(AppearancePreferences.rendering.read() == preferences.values, "原生排版快照必须来自当前外观设置")
        require(descendants(host).contains { $0 === editor } && model.submission == typed && editor.string == typed
                && editor.selectedRange() == selection && undo.canUndo, "缩放丢失输入、选区、撤销或原生编辑器")
        let bounds = host.convert(editor.bounds, from: editor)
        require(bounds.width > 0 && bounds.height > 0 && host.bounds.insetBy(dx: -1, dy: -1).contains(bounds),
                "缩放后输入框脱离工作区边界")
        guard let codeEditor = descendants(host).compactMap({ $0 as? TranscriptTextView }).first(where: { $0.string.contains(code) }),
              let codeSize = (codeEditor.textStorage?.attribute(.font, at: 0, effectiveRange: nil) as? NSFont)?.pointSize,
              let editorSize = editor.font?.pointSize else {
            require(false, "未找到工作区代码文本和输入区字号")
            exit(1)
        }
        let caption = TranscriptTypography.current.caption.pointSize
        let spacing = TranscriptRowLayout.blockSpacing
        let context = workspace.composerContext(for: tab)
        require(context.chosenModel == selectionModel && context.nextTurnEffort == "high"
                && context.effectivePermissionMode?.id == permission.id, "缩放丢失执行配置")
        let execution = executionButton("composer-agent-model", in: host)
        if let send = executionButton("composer-submit", in: host), let font = send.font {
            require(send.bounds.height >= ceil(font.ascender - font.descender) &&
                    host.bounds.contains(host.convert(send.bounds, from: send)),
                    "发送按钮应完整容纳缩放后的文字并留在工作区（\(percent)%）")
        } else {
            require(false, "工作区的发送按钮不可见")
        }
        if wide {
            require(execution?.title.contains("示例代理") == true && execution?.title.contains("代理示例模型") == true
                    && execution?.title.contains("high") == true, "宽窗未显示代理、模型和推理档位（\(percent)%）")
            require(execution.map { $0.bounds.width >= $0.intrinsicContentSize.width - 1 } == true,
                    "宽窗执行配置文字被截断（\(percent)%）")
        } else {
            require(execution?.title.hasSuffix("代理示例模型（high）") == true, "窄窗未展示模型与推理摘要")
            require((execution?.accessibilityValue() as? String)?.contains("示例代理") == true,
                    "窄窗执行入口的辅助功能值应保留代理名")
        }
        require(execution.map { host.bounds.contains(host.convert($0.bounds, from: $0)) } == true,
                "执行配置超出工作区边界")
        let rows = descendants(host).compactMap { $0 as? SessionListRowCell }.filter { !$0.isHiddenOrHasHiddenAncestor }
        require(!rows.isEmpty, "会话列表没有可见行（\(percent)%）")
        let titles = rows.compactMap { row -> NSTextField? in
            let title = row.subviews.compactMap { $0 as? NSTextField }.first { $0.stringValue == row.accessibilityLabel() }
            require(title != nil, "会话行的辅助功能名称与可见标题不一致（\(percent)%）")
            guard let title else { return nil }
            require(row.bounds.contains(title.frame) && title.frame.height >= title.intrinsicContentSize.height && title.frame.width > 0,
                    "会话标题超出行或高度不足（\(percent)%），行 \(row.bounds)，标题 \(title.frame)，所需高度 \(title.intrinsicContentSize.height)")
            return title
        }
        let listSize = titles.first?.font?.pointSize ?? 0
        let agentWidth = execution?.intrinsicContentSize.width ?? 0
        measurements.append(["sample": name, "zoom": percent, "width": host.bounds.width, "composerFont": editorSize,
                             "codeFont": codeSize, "captionFont": caption, "messageSpacing": spacing,
                             "executionMenuWidth": agentWidth, "listTitleFont": listSize,
                             "composerFrame": NSStringFromRect(bounds)])
        capture(host, as: name)
        return [editorSize, codeSize, caption, spacing, agentWidth, listSize]
    }
    let standard = measure(100, name: "zoom-workspace-100")
    preferences.adjustZoom(by: -1); preferences.adjustZoom(by: -1)
    let small = measure(80, name: "zoom-workspace-80")
    preferences.resetZoom()
    preferences.adjustZoom(by: 1); preferences.adjustZoom(by: 1); preferences.adjustZoom(by: 1)
    let large = measure(150, name: "zoom-workspace-150")
    require(zip(small, standard).allSatisfy { $0 < $1 } && zip(standard, large).allSatisfy { $0 < $1 },
            "字号或间距未随 80%、100%、150% 递增")
    window.setContentSize(NSSize(width: 720, height: size.height))
    _ = measure(150, name: "zoom-workspace-narrow-150", wide: false)
    window.setContentSize(size)
    _ = measure(150, name: "zoom-workspace-restored-150")
    preferences.resetZoom()
    layout(host)
    require(editor.font?.pointSize == standard[0], "恢复 100% 后输入区仍使用放大字号")
    undo.undo()
    require(model.submission == draft && editor.string == draft, "缩放后无法撤销原有输入")

    window.setContentSize(NSSize(width: 1_200, height: size.height))
    let cwd = "/synthetic/zoom-workspace"
    require(workspace.openNewConversationTab(runtimeID: "sample-instance", cwd: cwd) != nil, "无法创建带工作目录的合成草稿")
    func measureDirectory(_ percent: Int) -> CGFloat {
        layout(host)
        guard let menu = executionButton("composer-execution-location", in: host), menu.title.contains("zoom-workspace") else {
            require(false, "未发送会话未显示项目选择")
            return 0
        }
        require(host.bounds.contains(host.convert(menu.bounds, from: menu)), "项目控件超出工作区边界")
        require(menu.bounds.width >= menu.intrinsicContentSize.width - 1, "项目名在可用空间充足时被截断（\(percent)%）")
        capture(host, as: "zoom-draft-\(percent)")
        return menu.intrinsicContentSize.width
    }
    let directoryWidth = measureDirectory(100)
    preferences.adjustZoom(by: 1); preferences.adjustZoom(by: 1); preferences.adjustZoom(by: 1)
    require(measureDirectory(150) > directoryWidth, "项目标签未随缩放加宽")
    window.contentView = nil

    let settings = SettingsWindowController(store: device, navigator: SettingsNavigator(), hub: nil)
    guard let settingsWindow = settings.window, let form = settings.currentPage?.view else {
        require(false, "通用设置未装入原生页面")
        exit(1)
    }
    settingsWindow.appearance = appearance
    settingsWindow.setContentSize(settingsWindow.contentMinSize)
    layout(form)
    capture(form, as: "zoom-settings-narrow-150")
    try! JSONSerialization.data(withJSONObject: measurements, options: [.prettyPrinted, .sortedKeys])
        .write(to: home.appendingPathComponent("render-measurements.json"))
    safe()
    FileHandle.standardError.write(Data("PASS appearance zoom: shortcuts, persistence, live composer and undo, execution controls and working directory, narrow workspace, transcript and settings\n".utf8))
    exit(0)
}

@MainActor func navigationTranscriptChecks(home: URL) -> Never {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    func descendants(_ root: NSView) -> [NSView] { [root] + root.subviews.flatMap(descendants) }
    workspaceContinuityChecks(home: home)
    let device = DeviceStore.preview()
    let window = ConversationWindowModel(application: device, kind: .workspace)
    let original = window.focused
    original.store.selectConversation(id: "sample-0")
    let draft = window.composer(for: original)
    draft.fillIfEmpty("PRESERVED SYNTHETIC DRAFT", attachments: [])
    original.store.noteFocused()
    let count = window.tabCount
    precondition(ConversationWindowModel.openNotificationConversation("sample-1", application: device) === window)
    let notified = window.focused
    precondition(window.tabCount == count + 1 && notified !== original)
    precondition(original.store.loadedConversationID == "sample-0" && draft.submission == "PRESERVED SYNTHETIC DRAFT")
    window.selectTab(original.id)
    precondition(ConversationWindowModel.openNotificationConversation("sample-1", application: device) === window)
    precondition(window.focused === notified && window.tabCount == count + 1)
    let second = ConversationWindowModel(application: device, kind: .workspace)
    second.focused.store.selectConversation(id: "sample-2")
    window.selectTab(original.id)
    precondition(ConversationWindowModel.openNotificationConversation("sample-2", application: device) === second)
    precondition(second.tabCount == 1 && window.focused === original)
    original.outlineCollapsed = true
    original.beginFind()
    precondition(!original.outlineCollapsed)
    note("PASS notification navigation: new tab preserves original conversation/draft; repeated and other-window targets reuse their tab; find reveals full transcript")

    let now: Int64 = 1_793_793_600_000
    let messages: [DeliveredMessage] = [
        .init(id: "user", role: .user, timestampUnixMs: now, blocks: [.text(text: "合成输入")]),
        .init(id: "work", role: .assistant, timestampUnixMs: now, blocks: [
            .text(text: "记录工作步骤"),
            .reasoning(summary: "隐藏推理", text: .inline(text: "A Café Needle inside work.")),
            .tool(toolId: "unrelated", title: "无关工具", state: .completed, output: .inline(text: "UNRELATED HIDDEN DETAIL"), linkedConversationId: nil)
        ]),
        .init(id: "deferred", role: .assistant, timestampUnixMs: now, blocks: [
            .tool(toolId: "deferred-tool", title: "延迟工具", state: .completed, output: .deferred(bytes: 4096), linkedConversationId: nil)
        ]),
        .init(id: "answer", role: .assistant, timestampUnixMs: now, blocks: [.text(text: "结果 Needle\n\n```swift\nlet needle = true\n```")])
    ]
    let turn = TranscriptTurn(id: "turn", userMessageId: "user", segments: [TranscriptSegment(id: "turn", workMessageIds: ["work", "deferred"], workSteps: [], workStatus: [], live: nil, reply: ("answer" as String?).map { TranscriptBlockRange(id: $0, messageId: $0, start: 0, end: UInt32.max) }, isRunning: false, showsTurnDetails: true)], durationMs: 1200, isRunning: false, canFork: true, outcome: .completed, settings: nil, usage: nil)
    let model = TranscriptModel()
    func deliver(_ value: TranscriptTurn, messages: [DeliveredMessage]) {
        var items: [TranscriptItem] = [.message(id: "user", messageId: "user"), .work(turnId: "turn", segmentId: "turn")]
        if let reply = value.segments.compactMap(\.reply).last { items.append(.message(id: reply.id, messageId: reply.messageId)) }
        let source = TranscriptFixture(messages, turns: [value], items: items, outline: ["user"], editable: ["user"])
        model.apply(source, editing: .asReported)
    }
    let source = TranscriptFixture(messages, turns: [turn], outline: ["user"], editable: ["user"])
    model.apply(source, editing: .disabled)
    let firstRow = model.rows.first!
    precondition(!firstRow.edit && model.items(for: .outline).map(\.id) == ["user"])
    let revision = model.contentRevision
    model.apply(source, editing: .asReported)
    precondition(model.rows.first === firstRow && firstRow.edit && model.contentRevision == revision + 1)
    model.apply(source, editing: .asReported)
    precondition(model.contentRevision == revision + 1, "相同快照不应触发重新布局")
    precondition(model.location(of: "work").workID == "work:turn")
    var streaming = turn
    streaming.isRunning = true
    streaming.segments[0].isRunning = true
    streaming.outcome = nil
    var partial = messages
    partial[3].completed = false
    deliver(streaming, messages: partial)
    precondition(model.rows.filter(\.copies).map(\.id) == ["user"])
    var failed = turn
    failed.outcome = .failed
    failed.segments[0].reply = nil
    deliver(failed, messages: Array(messages.dropLast()))
    precondition(model.rows.filter(\.copies).map(\.id) == ["user"])
    deliver(turn, messages: messages)
    precondition(model.rows.filter(\.copies).map(\.id) == ["user", "answer"])
    let find = TranscriptFind()
    let controller = TranscriptTableController()
    controller.observeFind(find)
    let scroll = controller.view()
    let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 960, height: 1000), styleMask: [.borderless], backing: .buffered, defer: false)
    host.contentView = scroll
    var loaded: Set<String> = []
    func input(jump: TranscriptJump? = nil) -> TranscriptTableInput {
        TranscriptTableInput(conversationID: "synthetic", items: model.items(for: .conversation), revision: model.contentRevision, workStatus: nil, outlineCollapsed: false, outlineAnchorID: nil, bottomRequest: 0, jump: jump, followingChanged: { _ in }, outlineToggle: { _ in }, loadPayloads: { loaded.formUnion($0) }, openConversation: { _ in }, openAgentURI: { _ in }, openArtifact: { _ in }, editMessage: { _ in {} }, forkConversation: { _ in }, describeSettings: { _ in nil })
    }
    func cell(_ id: String) -> TranscriptCellView? { scroll.documentView?.subviews.compactMap { $0 as? TranscriptCellView }.first { $0.rowID == id } }
    func checkCopyButtons() {
        let owners = scroll.documentView!.subviews.compactMap { $0 as? TranscriptCellView }.filter {
            !$0.isHidden && $0.subviews.contains { $0 is MessageCopyButton && !$0.isHidden }
        }.compactMap(\.rowID)
        precondition(owners.sorted() == ["answer", "user"], "只有用户消息与最终回复可以显示复制消息按钮")
    }
    controller.update(input())
    checkCopyButtons()
    precondition(cell("work") == nil, "完成的工作默认保持折叠")
    find.isShown = true
    find.query = "needle"
    precondition(find.matches(in: model) == ["work", "answer"])
    precondition(loaded == ["deferred"], "仅搜索期间读取延迟文本")
    controller.update(input(jump: .init(id: "work", token: 1)))
    guard let work = cell("work"), let answer = cell("answer"), let user = cell("user") else { fatalError("命中工作行未展开或未物化") }
    let workText = descendants(work).compactMap { $0 as? TranscriptTextView }.filter { !$0.isHidden }
    precondition(workText.contains { $0.string == "A Café Needle inside work." })
    precondition(!workText.contains { $0.string == "UNRELATED HIDDEN DETAIL" }, "不展开未命中的工具详情")
    let highlighted = workText.first { $0.string.contains("Needle") }!
    let range = TranscriptSearch.ranges(in: highlighted.string, query: "needle").first!
    precondition(highlighted.layoutManager?.temporaryAttribute(.backgroundColor, atCharacterIndex: range.location, effectiveRange: nil) != nil)
    let code = descendants(answer).compactMap { $0 as? TranscriptTextView }.first { $0.string.contains("let needle") }!
    precondition(code.layoutManager?.temporaryAttribute(.backgroundColor, atCharacterIndex: 4, effectiveRange: nil) != nil)
    precondition(TranscriptSearch.ranges(in: "Café CAFE", query: "cafe").count == 2)
    find.isShown = false
    precondition(highlighted.layoutManager?.temporaryAttribute(.backgroundColor, atCharacterIndex: range.location, effectiveRange: nil) == nil)
    find.isShown = true
    note("PASS transcript search: folded reasoning and reply results; selected work/disclosure opens; unrelated detail stays folded; deferred text loads; prose/code highlights clear with find")

    func timeLabel(_ cell: TranscriptCellView) -> TranscriptTextView? { cell.subviews.compactMap { $0 as? TranscriptTextView }.first { $0.accessibilityIdentifier() == "message-created-at" } }
    checkCopyButtons()
    precondition(timeLabel(work) == nil)
    func pointer(in row: NSView) -> NSPoint {
        let shown = row.visibleRect.intersection(row.bounds)
        return row.convert(NSPoint(x: shown.midX, y: shown.midY), to: nil)
    }
    for row in [user, answer] {
        let label = timeLabel(row)!
        let buttons = row.subviews.compactMap { $0 as? NSButton }.filter { !$0.isHidden }
        let controls: [NSView] = [label] + buttons
        precondition(!buttons.isEmpty && controls.allSatisfy { $0.alphaValue == 0 })
        row.hover.pointerForCheck = pointer(in: row)
        for shown in [true, false] {
            let event = NSEvent.enterExitEvent(with: shown ? .mouseEntered : .mouseExited, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: host.windowNumber, context: nil, eventNumber: 0, trackingNumber: 0, userData: nil)!
            if shown { row.hover.mouseEntered(with: event) } else { row.hover.mouseExited(with: event) }
            let expected: CGFloat = shown ? 1 : 0
            let end = Date().addingTimeInterval(2)
            while controls.contains(where: { $0.alphaValue != expected }), Date() < end {
                host.displayIfNeeded()
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
            precondition(controls.allSatisfy { $0.alphaValue == expected },
                "hover \(row.rowID ?? "nil") shown=\(shown) controls=\(controls.map { (String(describing: type(of: $0)), $0.alphaValue) })")
        }
    }
    let creationTimes = descendants(scroll).compactMap { $0 as? TranscriptTextView }.filter { $0.accessibilityIdentifier() == "message-created-at" && !$0.isHidden }
    precondition(creationTimes.count == 2, "仅真实用户消息和最终回复拥有创建时间")
    answer.hover.pointerForCheck = pointer(in: answer)
    answer.hover.mouseEntered(with: NSEvent.enterExitEvent(with: .mouseEntered, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil, eventNumber: 0, trackingNumber: 0, userData: nil)!)
    RunLoop.main.run(until: Date().addingTimeInterval(0.18))
    scroll.layoutSubtreeIfNeeded(); scroll.displayIfNeeded()
    if let bitmap = scroll.bitmapImageRepForCachingDisplay(in: scroll.bounds) {
        scroll.cacheDisplay(in: scroll.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent("transcript-search.png"))
    }
    precondition(!host.isVisible && !host.isKeyWindow && !NSApp.isActive)
    note("PASS message creation time: only real messages; copy/edit/fork and time share hover visibility; no work-footer or assistant-top time; hidden native window never activated")
    exit(0)
}
#endif
