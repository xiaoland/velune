#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import VeluneBindings

@MainActor func composerControlsCheck() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    func note(_ value: String) { FileHandle.standardError.write(Data((value + "\n").utf8)) }
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.1)) }
    let directory = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] ?? "/tmp/velune-next-ux/composer", isDirectory: true)
    try! FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

    if CommandLine.arguments.contains("--check-composer-slash") { composerSlashChecks(directory: directory); exit(0) }

    if CommandLine.arguments.contains("--check-execution-icon") { composerExecutionIconChecks(directory: directory); exit(0) }

    if CommandLine.arguments.contains("--check-composer-wings") { composerWingChecks(directory: directory); exit(0) }

    if CommandLine.arguments.contains("--check-geometry") { composerGeometryChecks(directory: directory); exit(0) }

    if CommandLine.arguments.contains("--check-editor-visual") { messageEditorVisualCheck(directory: directory); exit(0) }

    if CommandLine.arguments.contains("--check-visual-states") { composerVisualStateChecks(directory: directory); exit(0) }

    var appearance = AppearanceValues()
    func column(_ width: CGFloat) -> (x: CGFloat, width: CGFloat) {
        appearance.composerColumn(in: NSRect(x: 0, y: 0, width: width, height: 300))
    }
    precondition(column(452) == (16, 420))
    precondition(column(832) == (116, 600))
    precondition(column(1632) == (216, 1200))
    appearance.composerWidthRatio = 0.5
    precondition(column(1632) == (416, 800))
    appearance.composerWidthRatio = 1
    precondition(column(1632) == (16, 1600))
    let screen = NSRect(x: -800, y: 40, width: 800, height: 600)
    let oversized = NSRect(x: -860, y: 15, width: 1320, height: 910)
    precondition(oversized.fitted(in: screen) == screen, "从宽屏移出的窗口应在小屏上完整可见")
    for y: CGFloat in [60, 290, 520] {
        let field = NSRect(x: -500, y: y, width: 530, height: 90)
        let suggestions = ComposerCompletionPanel.frame(for: field, preferredHeight: 300, in: screen)
        precondition(screen.contains(suggestions) && !field.intersects(suggestions) && suggestions.height > 0)
        if y == 520 { precondition(suggestions.maxY < field.minY && suggestions.height == 300) }
        if y == 60 { precondition(suggestions.minY > field.maxY && suggestions.height == 300) }
    }
    let encoded = try! JSONEncoder().encode(appearance)
    precondition(try! JSONDecoder().decode(AppearanceValues.self, from: encoded) == appearance)
    note("PASS composer width: 50/75/100%, narrow fit, centered with symmetric margins, ratio round-trip")

    KeyboardShortcutSettings.shared.load(home: nil) { _ in preconditionFailure("隐藏检查不写快捷键配置") }
    let model = ComposerModel()
    model.fillIfEmpty("synthetic input", attachments: [])
    var sent = 0, steered = 0
    let editor = ComposerEditorController(model: model, submit: { sent += 1 }, steer: { steered += 1 })
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 80), styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentView = editor.scrollView
    editor.scrollView.layoutSubtreeIfNeeded(); settle()
    let text = editor.textView
    precondition(window.makeFirstResponder(text))
    func key(_ modifiers: NSEvent.ModifierFlags = []) -> NSEvent {
        NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
                        windowNumber: window.windowNumber, context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)!
    }
    let other = NSWindow(contentRect: window.frame, styleMask: .borderless, backing: .buffered, defer: false)
    let suggestions = ComposerCompletion(kind: .reference, range: text.selectedRange(), items: [.init(id: "item", title: "提示")])
    model.setCompletion(suggestions)
    func escape(in host: NSWindow) -> Bool {
        let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: host.windowNumber, context: nil, characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}",
            isARepeat: false, keyCode: 53)!
        return KeyRouter.route(event)
    }
    precondition(!escape(in: other) && model.completion != nil, "另一窗口的 Escape 不能关闭当前输入的补全")
    precondition(escape(in: window) && model.completion == nil, "本窗口优先取消输入补全")
    precondition(!escape(in: window), "候选已经取消后，Escape 应继续交给命令处理")
    KeyboardShortcutSettings.shared.setSendMode(.returnSends)
    text.keyDown(with: key())
    text.keyDown(with: key(.command))
    text.keyDown(with: key([.command, .option]))
    precondition(sent == 1 && steered == 2)
    KeyboardShortcutSettings.shared.setSendMode(.commandReturnSends)
    text.keyDown(with: key(.command))
    text.keyDown(with: key([.command, .option]))
    precondition(sent == 2 && steered == 3)
    text.setMarkedText("合成组词", selectedRange: NSRange(location: 0, length: 4), replacementRange: text.selectedRange())
    precondition(text.hasMarkedText() && model.isComposing)
    let picker = ExecutionPickerList(placeholder: "搜索模型", identifier: "synthetic-model")
    picker.replace([.init(id: "first", title: "首个模型")])
    let initialPickerRow = picker.table.selectedRow
    var choseModel = false
    picker.choose = { _ in choseModel = true }
    for command in [#selector(NSResponder.moveDown(_:)), #selector(NSResponder.insertNewline(_:))] {
        precondition(!picker.control(picker.search, textView: text, doCommandBy: command), "组字时方向键和回车应留给输入法")
    }
    precondition(!choseModel && picker.table.selectedRow == initialPickerRow)
    text.keyDown(with: key(.command))
    precondition(sent == 2 && steered == 3, "输入法组词不能触发提交")
    text.unmarkText()
    precondition(!model.isComposing)
    text.isEditable = false
    text.keyDown(with: key(.command))
    precondition(sent == 2 && steered == 3, "禁用输入框不能提交")
    note("PASS native composer keys: Return/⌘Return/⌥⌘Return in both modes; marked text and disabled editor preserved")

    let pasteStorage = directory.appendingPathComponent("native-attachment-state", isDirectory: true)
    let pasteTransport = Transport(stateDirectory: pasteStorage, telemetry: .failure(TransportError.unavailable),
                                   remote: { throw TransportError.unavailable })
    let pasteStore = ConversationStore(device: DeviceStore(transport: pasteTransport))
    model.attach(pasteStore); text.isEditable = true
    let beforePaste = model.submission
    let board = NSPasteboard(name: .init("local.velune.composer-check.\(UUID())"))
    defer { board.releaseGlobally() }
    let image = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 2, pixelsHigh: 2, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    image.bitmapData?.initialize(repeating: 0, count: image.bytesPerRow * image.pixelsHigh)
    board.declareTypes([.png, .string], owner: nil)
    precondition(board.setData(image.representation(using: .png, properties: [:])!, forType: .png))
    precondition(board.setString("image fallback", forType: .string))
    precondition(text.readablePasteboardTypes.contains(.png) && text.readSelection(from: board, type: .png))
    precondition(model.attachments.count == 1, "粘贴 PNG 应在隔离附件目录创建一个文件")
    let file = directory.appendingPathComponent("synthetic-paste-\(UUID()).txt")
    try! Data("synthetic attachment".utf8).write(to: file)
    board.clearContents(); board.writeObjects([file as NSURL])
    precondition(text.readSelection(from: board, type: .fileURL) && model.attachments.count == 2 && model.submission == beforePaste)
    precondition(text.acceptsFileDrops && !model.addAttachments([file, directory]), "重复文件和目录不能报告附加成功")
    editor.allowsFileDrops = { false }
    precondition(!text.acceptsFileDrops, "输入框不得绕过所在会话对文件拖入的限制")
    editor.allowsFileDrops = nil
    for attachment in model.attachments { try? FileManager.default.removeItem(at: attachment) }
    note("PASS native PNG and Finder file paste use input attachments without replacing text or the user's clipboard")

    let draft = ComposerSubmission.Input(hasContent: true, isComposing: false)
    let composing = ComposerSubmission.Input(hasContent: true, isComposing: true)
    let empty = ComposerSubmission.Input(hasContent: false, isComposing: false)
    for submission in [ComposerSubmission.pending(.sending), .pending(.queueing), .pending(.resuming), .stopping, .blocked] {
        precondition(!submission.canSubmitDraft && !submission.canResume && !submission.enabled)
    }
    precondition(!composing.duringTurn(canQueue: true).canSubmitDraft)
    precondition(!draft.duringTurn(canQueue: false).canSubmitDraft)
    precondition(!empty.duringTurn(canQueue: true).canSubmitDraft)
    precondition(draft.duringTurn(canQueue: true).action == .queue)
    precondition(!composing.idle(canSend: true).canSubmitDraft)
    note("PASS submission admission: pending/stopping/blocked/composing/no-queue/empty states reject draft submission")

    ConversationStore.checkPendingSendCancellation { workspace in
        let store = workspace.focused.store
        let composer = ComposerViewController(store: store, model: workspace.composer(for: workspace.focused), layout: workspace,
            send: {}, steer: {}, submission: { .pending(.sending) }, resume: {})
        let host = composer.view
        let pendingWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 230), styleMask: [.borderless], backing: .buffered, defer: false)
        pendingWindow.contentViewController = composer
        composerCheckBackground(host)
        host.layoutSubtreeIfNeeded(); settle(); host.displayIfNeeded()
        if let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) {
            host.cacheDisplay(in: host.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("pending-send.png"))
        }
        guard let stop = composerCheckButton(in: host, id: "composer-stop") else { fatalError("未找到发送等待态的原生停止按钮") }
        precondition(stop.isEnabled, "发送等待态停止按钮不能被加载状态禁用")
        stop.performClick(nil)
        precondition(!pendingWindow.isVisible)
    }

    ConversationStore.checkSubAgentControls { workspace, child in
        let context = workspace.composerContext(for: workspace.focused)
        let store = context.store
        let composer = ComposerViewController(store: store, model: context.model, layout: workspace,
            send: context.send, steer: context.steer, submission: { context.submission() }, resume: context.resume)
        let size = NSSize(width: 800, height: child ? 160 : 390)
        let controller = NSViewController()
        let host = NSView(frame: NSRect(origin: .zero, size: size))
        controller.view = host
        let stack = NSStackView()
        stack.orientation = .vertical
        stack.alignment = .width
        stack.translatesAutoresizingMaskIntoConstraints = false
        host.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: host.topAnchor),
            stack.leadingAnchor.constraint(equalTo: host.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: host.trailingAnchor),
            stack.bottomAnchor.constraint(equalTo: host.bottomAnchor)
        ])
        if !child {
            let linked = ToolContentFactory.make(.agents, window: workspace, presentation: .detached)
            controller.addChild(linked)
            stack.addArrangedSubview(linked.view)
            linked.view.heightAnchor.constraint(equalToConstant: 220).isActive = true
        }
        controller.addChild(composer)
        stack.addArrangedSubview(composer.view)
        let native = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
        native.contentViewController = controller
        native.setContentSize(size)
        composerCheckBackground(host)
        host.layoutSubtreeIfNeeded(); settle(); host.layoutSubtreeIfNeeded(); host.displayIfNeeded()
        if !child && store.inputAccess == .readOnly {
            guard let editor = context.model.textView, editor.isEditable else {
                fatalError("只读普通会话必须保留可编辑的原生草稿输入框")
            }
            editor.insertText("停留在相同会话的草稿", replacementRange: NSRange(location: 0, length: editor.string.utf16.count))
            precondition(context.model.submission == "停留在相同会话的草稿")
            precondition(!context.submission().canSubmitDraft)
            context.send()
            precondition(context.model.submission == "停留在相同会话的草稿" && store.composerRequest == nil)
            note("PASS native composer edits a read-only parent draft and keeps submission blocked")
            return
        }
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("无法绘制Pi子会话检查") }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(child ? "pi-child-controls.png" : "pi-parent-controls.png"))
        precondition(!native.isVisible)
    }

    let device = DeviceStore.preview()
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    let input = workspace.composer(for: workspace.focused)
    var actionState = draft.idle(canSend: true)
    var actionLog: [String] = []
    let actionComposer = ComposerViewController(store: workspace.focused.store, model: input, layout: workspace,
        send: { actionLog.append("发送") }, steer: {}, submission: { actionState },
        resume: { actionLog.append("继续") }, inputTab: workspace.focused)
    let actionWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 230),
        styleMask: [.borderless], backing: .buffered, defer: false)
    actionWindow.contentViewController = actionComposer
    func pressSubmit(_ title: String, sends: Bool) {
        actionComposer.refresh()
        actionComposer.view.layoutSubtreeIfNeeded()
        guard let submit = composerCheckButton(in: actionComposer.view, id: "composer-submit") else { fatalError("未找到原生提交按钮") }
        precondition(submit.title == title && submit.isEnabled == sends)
        if !sends { precondition(submit.toolTip == title && submit.accessibilityHelp() == title) }
        let oldCount = actionLog.count
        submit.performClick(nil)
        precondition(actionLog.count == oldCount + (sends ? 1 : 0))
    }
    pressSubmit("发送", sends: true)
    actionState = empty.idle(canSend: true, canResume: true)
    pressSubmit("继续", sends: true)
    actionState = .pending(.sending)
    pressSubmit("正在发送…", sends: false)
    precondition(actionLog == ["发送", "继续"] && !actionWindow.isVisible)
    note("PASS native submission control dispatches send and resume and disables pending acceptance")

    let beforeSelection = ModelSelection.managed(modelRecordKey: "sample-model")
    let target = ComposerContext(tab: workspace.focused, model: input)
    target.selectModel(beforeSelection)
    let beforeRequest = ComposerContext(tab: workspace.focused, model: input).composerQuotaRequest
    precondition(beforeRequest.selection == beforeSelection)
    let afterSelection = ModelSelection.native(providerId: "sample", modelId: "sample-native")
    target.selectModel(afterSelection)
    let afterRequest = ComposerContext(tab: workspace.focused, model: input).composerQuotaRequest
    precondition(afterRequest.selection == afterSelection && beforeRequest != afterRequest)
    device.invalidateProviderReports()
    let reboundRequest = ComposerContext(tab: workspace.focused, model: input).composerQuotaRequest
    precondition(reboundRequest != afterRequest && reboundRequest.selection == afterSelection,
                 "换绑应失效旧额度请求并保留当前模型")
    note("PASS quota request follows model selection and invalidates a prior provider binding")
    composerQuotaPresentationChecks()

    let capturedAt = Int64(Date.now.timeIntervalSince1970 * 1_000)
    let observation = QuotaObservation(freshness: .fresh, windows: [
        QuotaWindowObservation(id: "kimi:limit_5h", modelIds: nil, usedPercent: 35, resetAtMs: capturedAt + 3_600_000,
            windowMs: 18_000_000, observedAtMs: capturedAt - 60_000, expiresAtMs: capturedAt + 600_000, pace: nil),
        QuotaWindowObservation(id: "kimi:limit_7d", modelIds: nil, usedPercent: 20, resetAtMs: capturedAt + 86_400_000,
            windowMs: 604_800_000, observedAtMs: capturedAt - 60_000, expiresAtMs: capturedAt + 600_000, pace: nil)
    ], balances: [], available: true, refreshing: false, problem: nil)
    let account = ComposerQuotaEntry(id: "provider:synthetic:kimi", name: "Kimi For Coding", origin: .provider, observation: observation, limits: [], credits: nil)
    var sample = device.previewSnapshots["sample-0"]!
    sample.usage.contextTokens = 12_000
    sample.usage.contextWindow = 200_000
    target.store.checkAccess.apply(sample)
    let (modelPicker, _) = actionComposer.execution.checkPreparePickers()
    actionComposer.refresh()
    actionComposer.view.layoutSubtreeIfNeeded()
    let status = actionComposer.execution.status
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    func quotaEntry(_ view: NSView) -> NSButton? {
        descendants(view).compactMap { $0 as? NSButton }.first { $0.title == "账户与额度…" && !$0.isHiddenOrHasHiddenAncestor }
    }
    guard let pin = composerCheckButton(in: actionComposer.view, id: "composer-status-contextUsage"),
          quotaEntry(modelPicker.view) == nil, let more = modelPicker.options()?.more(),
          let pickerEntry = more.item(withTitle: "账户与额度…"), pickerEntry.isEnabled else { fatalError("缺少会话状态或执行设置中的额度入口") }
    pin.performClick(nil)
    guard let detailController = status.checkDetails, let statusEntry = quotaEntry(detailController.view) else {
        fatalError("会话状态应可直接打开账户与额度")
    }
    statusEntry.performClick(nil)
    guard let quota = status.checkQuota else { fatalError("会话状态没有打开额度详情") }
    let buttons = descendants(quota.view).compactMap { ($0 as? NSButton)?.title }
    precondition(buttons.contains("重新读取额度") && buttons.contains("选择模型…"), "额度详情应保留重读和换模型操作")
    more.performActionForItem(at: more.index(of: pickerEntry))
    precondition(status.checkQuota != nil && status.checkQuota !== quota, "执行设置仍应能打开额度详情")
    let quotaController = status.checkQuota as! ConversationStatusDetailsController
    let quotaFixture = observation.windows[0]
    let settingsForm = SettingsFormView(grouped: true)
    QuotaPresentation.group(windows: [quotaFixture], limits: [], freshness: .fresh, display: .remaining, in: settingsForm)
    let settingsWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 370, height: 115),
                                  styleMask: [.borderless], backing: .buffered, defer: false)
    settingsWindow.contentView = SettingsControls.scroll(settingsForm, inset: 12)
    settingsWindow.contentView?.layoutSubtreeIfNeeded()
    let settingsGauge = descendants(settingsForm).compactMap { $0 as? QuotaGauge }.first
    note("Settings quota gauge width: \(settingsGauge?.frame.width ?? -1), height: \(settingsGauge?.frame.height ?? -1)")
    precondition((settingsGauge?.frame.width ?? 0) >= 48 && (settingsGauge?.frame.height ?? 0) > 0,
                 "设置额度表单应为进度条分配可见尺寸")
    quotaController.update(status: .init(), accounts: [account], branch: nil,
                           display: .used, quotaDisplay: .remaining, quotaProblem: nil)
    let quotaSize = quotaController.initialPopoverSize()
    let quotaWindow = NSWindow(contentRect: NSRect(origin: .zero, size: quotaSize),
                               styleMask: [.borderless], backing: .buffered, defer: false)
    quotaWindow.contentViewController = quotaController
    quotaWindow.setContentSize(quotaSize)
    let quotaView = quotaController.view
    func captureQuota(_ name: String, check: ((NSBitmapImageRep) -> Void)? = nil) {
        for (appearance, suffix) in [(NSAppearance.Name.aqua, "light"), (.darkAqua, "dark")] {
            quotaWindow.appearance = NSAppearance(named: appearance)
            composerCheckBackground(quotaView)
            quotaView.layoutSubtreeIfNeeded()
            settle()
            quotaView.layoutSubtreeIfNeeded()
            guard let bitmap = quotaView.bitmapImageRepForCachingDisplay(in: quotaView.bounds) else {
                preconditionFailure("无法绘制账户与额度面板")
            }
            quotaView.cacheDisplay(in: quotaView.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("\(name)-\(suffix).png"))
            check?(bitmap)
        }
    }
    func gaugeColor(_ gauge: QuotaGauge, in bitmap: NSBitmapImageRep, at fraction: CGFloat, offset: CGFloat = 0) -> NSColor {
        let rect = quotaView.convert(gauge.bounds, from: gauge)
        let x = (rect.minX + rect.width * fraction) / quotaView.bounds.width
        let y = (rect.midY + offset) / quotaView.bounds.height
        return bitmap.colorAt(x: Int(x * CGFloat(bitmap.pixelsWide)),
                              y: Int((quotaView.isFlipped ? y : 1 - y) * CGFloat(bitmap.pixelsHigh)))!.usingColorSpace(.sRGB)!
    }
    func luminance(_ color: NSColor) -> CGFloat {
        zip([color.redComponent, color.greenComponent, color.blueComponent], [0.2126, 0.7152, 0.0722]).reduce(0) { sum, channel in
            let (value, weight) = channel
            return sum + weight * (value <= 0.04045 ? value / 12.92 : pow((value + 0.055) / 1.055, 2.4))
        }
    }
    func colorDistance(_ first: NSColor, _ second: NSColor) -> CGFloat {
        sqrt(pow(first.redComponent - second.redComponent, 2)
            + pow(first.greenComponent - second.greenComponent, 2)
            + pow(first.blueComponent - second.blueComponent, 2))
    }
    let gauges = descendants(quotaView).compactMap { $0 as? QuotaGauge }
    let expectedMarkers = [0.2, 1.0 / 7.0]
    precondition(gauges.count == 2 && zip(gauges, expectedMarkers).allSatisfy { gauge, expected in
        gauge.timeMarker.map { abs($0 - expected) < 0.01 } == true
    }, "新鲜窗口应在剩余方向投出时间竖线位置")
    let currentTitles = descendants(quotaView).compactMap { ($0 as? NSTextField)?.stringValue }
    let timeFields = descendants(quotaView).compactMap { $0 as? NSTextField }
        .filter { $0.stringValue.contains("还剩") && $0.stringValue.contains("/") }
    precondition(timeFields.count == 2 && timeFields.allSatisfy {
        !$0.isHiddenOrHasHiddenAncestor && $0.bounds.width > 24 && $0.bounds.height >= 8
    }, "新鲜窗口应显示可读的时间进度")
    precondition(currentTitles.allSatisfy { !$0.contains("重置于") && $0 != "剩余 65%" && $0 != "剩余 80%" },
                 "正常窗口不应重复方向或占用一行显示绝对重置时间")
    precondition(gauges.allSatisfy { $0.toolTip?.contains("重置于") == true && $0.accessibilityHelp()?.contains("重置于") == true },
                 "正常窗口的绝对重置时间应进入悬停提示和无障碍说明")
    captureQuota("account-quota-current") { bitmap in
        for gauge in gauges {
            let fill = luminance(gaugeColor(gauge, in: bitmap, at: 0.35))
            let track = luminance(gaugeColor(gauge, in: bitmap, at: 0.91))
            let contrast = (max(fill, track) + 0.05) / (min(fill, track) + 0.05)
            note("Quota fill/track contrast: \(contrast)")
            precondition(contrast >= 3, "额度填充和轨道应清晰可辨")
            if let marker = gauge.timeMarker {
                let center = gaugeColor(gauge, in: bitmap, at: CGFloat(marker))
                let side = gaugeColor(gauge, in: bitmap, at: CGFloat(marker) + 6 / gauge.frame.width)
                precondition(colorDistance(center, side) > 0.08, "时间竖线应在填充内外都清楚可见")
            }
        }
    }
    precondition(gauges.count == 2 && gauges.allSatisfy { $0.frame.width >= 24 && $0.frame.height > 0 },
                 "Account & Quota 应显示两个有有效布局的额度条")
    precondition(descendants(quotaView).compactMap { ($0 as? NSButton)?.title }.allSatisfy { $0 != "历史…" },
                 "账户与额度面板不应在每个窗口后重复历史按钮")
    precondition(gauges.map(\.percent) == [65, 80], "额度条应与剩余百分比同向")
    let now = Int64(Date.now.timeIntervalSince1970 * 1_000)
    var capped = account
    capped.limits = [QuotaLimit(windowId: observation.windows[1].id, maxUsedPercent: 100, dailyPercent: 14)]
    capped.observation.windows[1].policy = QuotaPolicyObservation(routeName: "worker", dailyUsedPercent: 14,
                                                                dailyResetAtMs: now + 3_600_000)
    quotaController.update(status: .init(), accounts: [capped], branch: nil,
                           display: .used, quotaDisplay: .remaining, quotaProblem: nil)
    let notes = descendants(quotaView).compactMap { ($0 as? NSTextField)?.stringValue }.joined()
    precondition(["已达每日上限", "今日已用 14% / 14%", "每日额度重置于", "路由「worker」"].allSatisfy { notes.contains($0) },
                 "每日上限应显示具体原因、今日用量、重置时间和生效路由")
    precondition(notes.contains("已达每日上限，今日已用 14% / 14%\n每日额度重置于"),
                 "每日上限必须和今日读数一起显示，不能紧接周期重置时间")
    quotaWindow.setContentSize(quotaController.initialPopoverSize())
    captureQuota("account-quota-daily")
    quotaWindow.setContentSize(quotaSize)
    var risky = account
    for (index, used) in [92.0, 100.0].enumerated() {
        risky.observation.windows[index].usedPercent = used
        risky.observation.windows[index].observedAtMs = now - 60_000
        risky.observation.windows[index].expiresAtMs = now + 600_000
        risky.observation.windows[index].resetAtMs = now + 1_800_000
    }
    quotaController.update(status: .init(), accounts: [risky], branch: nil,
                           display: .used, quotaDisplay: .remaining, quotaProblem: nil)
    quotaWindow.setContentSize(quotaController.initialPopoverSize())
    let warningTitles = descendants(quotaController.view).compactMap { ($0 as? NSTextField)?.stringValue }
    precondition(warningTitles.contains { $0.contains("本周期已用至少 90%") } && warningTitles.contains { $0.contains("已耗尽") },
                 "新鲜的 92% 和 100% 窗口应有可读的风险提示")
    precondition(warningTitles.contains { $0.contains("重置于") },
                 "接近用尽或耗尽时应直接显示绝对重置时间")
    let riskyGauges = descendants(quotaView).compactMap { $0 as? QuotaGauge }
    precondition(riskyGauges.count == 2 && riskyGauges[1].percent == 0, "剩余模式必须保留耗尽窗口的零填充")
    captureQuota("account-quota-limits") { bitmap in
        let center = gaugeColor(riskyGauges[1], in: bitmap, at: 0.5)
        let edge = gaugeColor(riskyGauges[1], in: bitmap, at: 0.5, offset: 2.5)
        precondition(abs(center.redComponent - center.greenComponent) < 0.1 && edge.redComponent - edge.greenComponent > 0.2,
                     "耗尽时应显示红色边框及未填充的轨道")
    }
    quotaController.update(status: .init(), accounts: [risky], branch: nil,
                           display: .used, quotaDisplay: .used, quotaProblem: nil)
    let usedGauges = descendants(quotaView).compactMap { $0 as? QuotaGauge }
    let expectedUsedMarkers = [0.9, 167.5 / 168.0]
    precondition(usedGauges.count == 2 && zip(usedGauges, expectedUsedMarkers).allSatisfy { gauge, expected in
        gauge.timeMarker.map { abs($0 - expected) < 0.01 } == true
    }, "已用模式的时间竖线应与填充方向一致")
    captureQuota("account-quota-limits-used") { bitmap in
        let orange = gaugeColor(usedGauges[0], in: bitmap, at: 0.5)
        let red = gaugeColor(usedGauges[1], in: bitmap, at: 0.5)
        precondition(orange.redComponent > orange.greenComponent && orange.greenComponent > orange.blueComponent,
                     "接近用尽的填充应为橙色")
        precondition(red.redComponent - red.greenComponent > 0.3, "已耗尽的填充应为红色")
    }
    risky.observation.freshness = .stale
    quotaController.update(status: .init(), accounts: [risky], branch: nil,
                           display: .used, quotaDisplay: .remaining, quotaProblem: nil)
    quotaWindow.setContentSize(quotaController.initialPopoverSize())
    let staleTitles = descendants(quotaController.view).compactMap { ($0 as? NSTextField)?.stringValue }
    precondition(staleTitles.allSatisfy { !$0.contains("已耗尽") && !$0.contains("本周期已用至少 90%") },
                 "过期读数不能触发当前风险提示")
    precondition(riskyGauges.allSatisfy { $0.timeMarker != nil }, "窗口重置前，过期读数仍应显示时间竖线")
    captureQuota("account-quota-history")
    note("PASS quota progress, direction and freshness states")
    quotaLayoutInvariantChecks(controller: quotaController, window: quotaWindow, account: account, settle: settle)
    quotaController.update(status: .init(), accounts: [], branch: nil,
                           display: .used, quotaDisplay: .remaining, quotaProblem: nil)
    precondition(descendants(quotaController.view).allSatisfy { !($0 is QuotaGauge) },
                 "没有额度观测时不应插入确定值额度条")
    detailController.update(status: target.store.conversationStatus, accounts: [account], branch: nil,
                            display: .used, quotaDisplay: .remaining, quotaProblem: nil)
    let details = detailController.view
    let detailSize = detailController.initialPopoverSize()
    let detailWindow = NSWindow(contentRect: NSRect(origin: .zero, size: detailSize), styleMask: [.borderless], backing: .buffered, defer: false)
    detailWindow.contentViewController = detailController
    detailWindow.setContentSize(detailSize)
    composerCheckBackground(details)
    details.layoutSubtreeIfNeeded(); settle()
    details.layoutSubtreeIfNeeded(); details.displayIfNeeded()
    guard let scroll = details.subviews.compactMap({ $0 as? NSScrollView }).first,
          let document = scroll.documentView else { fatalError("会话状态应包含可滚动的额度说明") }
    let frame = scroll.contentView.convert(document.bounds, from: document)
    let offset = scroll.contentView.isFlipped ? frame.minY - scroll.contentView.bounds.minY
        : scroll.contentView.bounds.maxY - frame.maxY
    precondition(abs(offset) < 1, "短额度说明应从标题下方开始，当前偏移 \(offset)")
    precondition(document.bounds.height <= scroll.contentSize.height, "单个账户的状态明细应完整可见")
    let labels = descendants(document).compactMap { ($0 as? NSTextField)?.stringValue }
    precondition(labels.contains("上下文") && labels.contains(account.name) && labels.contains { $0.contains("65%") },
                 "会话状态应同时显示上下文、当前账户和剩余额度")
    let statusLabels = descendants(details).compactMap { $0 as? NSTextField }
    let sizes = [(detailSize.width, ""), (360, "-narrow"), (detailSize.width, "-restored")]
    for (width, suffix) in sizes {
        detailWindow.setContentSize(NSSize(width: width, height: detailSize.height))
        details.layoutSubtreeIfNeeded()
        let leading = ["会话状态", "上下文", account.name].map { title in
            let label = statusLabels.first { $0.stringValue == title }!
            return details.convert(label.alignmentRect(forFrame: label.frame), from: label.superview).minX - details.bounds.minX
        }
        note("Conversation status at \(width) pt: title, context and account leading edges \(leading)")
        precondition(leading.allSatisfy { abs($0 - 12) < 1 }, "会话状态标题与正文应共用 12 pt 左边距，实际为 \(leading)")
        guard let bitmap = details.bitmapImageRepForCachingDisplay(in: details.bounds) else { fatalError("无法绘制会话状态") }
        details.cacheDisplay(in: details.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("selected-provider-quota\(suffix).png"))
    }
    target.selectModel(beforeSelection)
    input.fillIfEmpty("仅此轮忽略每日上限", attachments: [])
    actionState = draft.idle(canSend: true)
    let managed = ComposerContext(tab: workspace.focused, model: input)
    let request = managed.composerQuotaRequest
    guard let token = device.quotaStore.beginComposerRead(request, for: managed.store) else {
        fatalError("无法注入合成的当日额度")
    }
    device.quotaStore.finishComposerRead(.success([capped]), request: request, token: token, for: managed.store)
    actionComposer.refresh()
    let once = "忽略每日上限并发送"
    let submitButton = composerCheckButton(in: actionComposer.view, id: "composer-submit")
    precondition(submitButton?.menu?.item(withTitle: once) != nil, "应能从发送按钮单次跳过每日上限")
    status.showQuota(from: pin)
    guard let inspector = status.checkQuota, let action = descendants(inspector.view).compactMap({ $0 as? NSButton })
        .first(where: { $0.title == once }) else { fatalError("输入消息后应能从额度面板直接单次发送") }
    let sendPanel = inspector as! ConversationStatusDetailsController
    let sendWindow = NSWindow(contentRect: NSRect(origin: .zero, size: sendPanel.initialPopoverSize()),
                              styleMask: [.borderless], backing: .buffered, defer: false)
    sendWindow.contentViewController = sendPanel
    sendWindow.setContentSize(sendPanel.initialPopoverSize())
    composerCheckBackground(sendPanel.view)
    sendPanel.view.layoutSubtreeIfNeeded()
    precondition(action.frame.width >= action.fittingSize.width && !action.isHiddenOrHasHiddenAncestor,
                 "额度面板内的一次性发送操作应完整可见")
    if let bitmap = sendPanel.view.bitmapImageRepForCachingDisplay(in: sendPanel.view.bounds) {
        sendPanel.view.cacheDisplay(in: sendPanel.view.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("account-quota-send.png"))
    }
    action.performClick(nil)
    precondition(input.isEmpty && managed.store.snapshot?.messages.count == sample.messages.count + 1,
                 "一次性操作应只发送一次并消费本条草稿")
    target.selectModel(afterSelection)
    actionComposer.refresh()
    precondition(submitButton?.menu?.item(withTitle: once) == nil, "切换回原生模型后不应保留额度操作")
    sample.conversation.parentConversationID = "synthetic-parent"
    target.store.checkAccess.apply(sample)
    actionComposer.refresh()
    pin.performClick(nil)
    guard let childDetails = status.checkDetails else { fatalError("子会话应保留状态详情") }
    precondition(quotaEntry(childDetails.view) == nil && modelPicker.options()?.more().item(withTitle: "账户与额度…") == nil,
                 "子会话的执行设置和状态详情都不应提供账户额度入口")
    precondition(descendants(childDetails.view).contains { ($0 as? NSButton)?.title == "自定义状态栏…" },
                 "子会话应保留自定义状态栏入口")
    precondition(!window.isVisible && !detailWindow.isVisible && NSApp.activationPolicy() == .prohibited)
    note("PASS native status and execution settings both open account quota; inline synthetic Kimi 5h/7d observations remain visible")
    exit(0)
}

@MainActor private func composerQuotaPresentationChecks() {
    let windows = [
        QuotaWindowObservation(id: "5h", modelIds: nil, usedPercent: 54, resetAtMs: 1_800_003_600_000,
                               windowMs: 18_000_000, observedAtMs: 1_800_000_000_000, expiresAtMs: nil, pace: nil),
        QuotaWindowObservation(id: "opus", modelIds: ["opus"], usedPercent: 20, resetAtMs: nil,
                               windowMs: nil, observedAtMs: 1_800_000_000_000, expiresAtMs: nil, pace: nil),
    ]
    let observation = QuotaObservation(freshness: .fresh, windows: windows, balances: [],
                                       available: true, refreshing: false, problem: nil)
    let native = ComposerQuotaEntry(id: "login", name: "运行时", origin: .runtimeLogin, observation: observation,
                                    limits: [QuotaLimit(windowId: "5h", maxUsedPercent: 80)], credits: nil)
    precondition(native.windows == windows && native.limit(for: "5h") == 80 && native.limit(for: "opus") == nil)
    precondition(native.title == "运行时的登录额度" && !native.isRecorded)
    let recorded = ComposerQuotaEntry(id: "record", name: "运行时", origin: .conversationRecord,
                                      observation: observation, limits: [], credits: nil)
    precondition(recorded.isRecorded && recorded.title == "运行时会话记录中的限额")

    FileHandle.standardError.write(Data("PASS quota origin and limits\n".utf8))
}

@MainActor func composerCheckBackground(_ view: NSView) {
    view.wantsLayer = true
    view.effectiveAppearance.performAsCurrentDrawingAppearance {
        view.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    }
}

@MainActor func composerCheckButton(in view: NSView, id: String) -> NSButton? {
    if let button = view as? NSButton, button.accessibilityIdentifier() == id, !button.isHiddenOrHasHiddenAncestor { return button }
    return view.subviews.lazy.compactMap { composerCheckButton(in: $0, id: id) }.first
}
#endif
