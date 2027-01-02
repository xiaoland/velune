#if VELUNE_DEV_CHECKS
import AppKit
import ObjectiveC
import VeluneBindings

@MainActor private final class RuntimeRecoveryCheckWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refusePresentation() -> Never {
        FileHandle.standardError.write(Data("FAIL runtime recovery: presentation requested\n".utf8)); exit(1)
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

@MainActor func runtimeRecoveryNativeChecks(home: URL) -> Never {
    func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("FAIL runtime recovery: \(message)\n".utf8)); exit(1)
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
    var windows: [RuntimeRecoveryCheckWindow] = []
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
    let detail = "Login expired. Please run /login\nClaude Code 错误类型：authentication_failed"
    var evidence: [[String: Any]] = []
    var captures: [String] = []
    var dismissClicks = 0, workCollapseClicks = 0
    for dark in [false, true] {
        NSApp.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        for width: CGFloat in [420, 853, 900, 1637] {
            let device = DeviceStore.preview()
            let model = ConversationWindowModel(application: device, kind: .workspace)
            let docked = width == 853
            if docked {
                model.tools.move(.composer, to: .docked(.bottom))
            }
            let store = model.focused.store
            let user = DeliveredMessage(id: "auth-user", role: .user, blocks: [.text(text: "合成请求：核对异常结束原因")])
            let tool = DeliveredMessage(id: "auth-tool", role: .assistant,
                blocks: [.tool(toolId: "tool-check", title: "合成工具工作", state: .completed,
                               output: .inline(text: "仅用于折叠工作过程验收"), linkedConversationId: nil)])
            var dismissedID: String?
            func deliver(_ sequence: UInt64, failureID: String = "auth-failure", completed: Bool = false,
                         newUser: Bool = false, noticeOnly: Bool = false, retry: RuntimeRetry? = nil,
                         guestConnectionLost: Bool = false, detailText: String? = nil) {
                let failure = DeliveredMessage(id: failureID, role: .system,
                    blocks: noticeOnly ? [.notice(text: detail)] : [.runtimeFailure(failure: .other, detail: detailText ?? detail, retry: retry)])
                let reply = DeliveredMessage(id: "auth-success", role: .assistant, blocks: [.text(text: "同轮后续真实成功回复（合成）")])
                let next = DeliveredMessage(id: "next-user", role: .user, blocks: [.text(text: "新的用户轮次（合成）")])
                let messages = [user, tool, failure] + (completed ? [reply] : []) + (newUser ? [next] : [])
                let turn = TranscriptTurn(id: "turn:auth", userMessageId: user.id, segments: [TranscriptSegment(id: "turn:auth", workMessageIds: [tool.id, failure.id], workSteps: [], workStatus: [], live: nil, reply: (completed ? reply.id : nil as String?).map { TranscriptBlockRange(id: "message:" + $0, messageId: $0, start: 0, end: UInt32.max) }, isRunning: false, showsTurnDetails: true)], durationMs: 500, isRunning: false, canFork: false, outcome: completed ? .completed : .failed, settings: nil, usage: nil)
                var items: [TranscriptItem] = [.message(id: "message:" + user.id, messageId: user.id), .work(turnId: turn.id, segmentId: turn.id)]
                if completed { items.append(.message(id: "message:" + reply.id, messageId: reply.id)) }
                if newUser { items.append(.message(id: "message:" + next.id, messageId: next.id)) }
                let summary = ConversationSummary(id: "auth-recovery-fixture", title: .native("合成认证失败"),
                    updatedAtUnixMs: nil, createdAtUnixMs: nil, runtimeId: "sample-instance", cwd: nil,
                    canRename: false, canDelete: false, parentConversationId: nil, nativeReadState: nil)
                var followUp = FollowUp()
                followUp.guestConnectionLost = guestConnectionLost
                if !noticeOnly && !completed && !newUser && dismissedID != failureID {
                    followUp.failureNotice = .init(id: failureID, messageId: failureID, failure: .other,
                        detail: detailText ?? detail, retry: retry, active: retry == .native)
                }
                let snapshot = DeliveredSnapshot(cursor: .init(generation: 808, sequence: sequence), base: nil,
                    messageIds: messages.map(\.id), messages: messages, conversation: summary,
                    contextRuntimeId: "sample-instance", resourceId: nil, modelRecordKey: nil,
                    runState: completed ? .idle : .failed, transcriptTurns: [turn], usage: .init(), transcriptItems: items,
                    transcriptOutline: [], transcriptMessageIdentities: messages.map { .init(id: "message:" + $0.id, messageId: $0.id) },
                    messageIdentityConfirmations: [], pendingInteractions: [],
                    actions: .init(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true),
                    followUp: followUp, subAgents: [], collaborators: [])
                store.adopt(SnapshotResult(snapshot: snapshot))
            }
            deliver(1)
            guard let original = store.runtimeRecovery else { fail("typed authentication failure must reach the current recovery selector") }
            require(original.failure == .other && original.detail == detail && original.retry == nil && !original.active,
                    "authentication failure keeps native detail without inventing retry")
            let host = ConversationDetailViewController(window: model, tab: model.focused)
            let size = NSSize(width: width, height: 620)
            let frame = NSRect(origin: .zero, size: size)
            host.view.frame = frame
            let window = RuntimeRecoveryCheckWindow(contentRect: frame,
                                                    styleMask: [.borderless], backing: .buffered, defer: true)
            windows.append(window)
            window.isReleasedWhenClosed = false; window.isRestorable = false
            window.contentViewController = host
            composerCheckBackground(host.view)
            window.setContentSize(size)
            func layout() { for _ in 0..<5 { host.view.layoutSubtreeIfNeeded(); settle() } }
            func closeButtons() -> [NSButton] {
                let visible = descendants(host.view).filter { !$0.isHiddenOrHasHiddenAncestor }
                return visible.compactMap { $0 as? NSButton }.filter { $0.accessibilityLabel() == "忽略此提示" }
            }
            func capture(_ state: String) {
                let name = "recovery-\(state)-\(dark ? "dark" : "light")-\(Int(width))"
                guard let bitmap = host.view.bitmapImageRepForCachingDisplay(in: host.view.bounds) else { fail("native recovery capture unavailable") }
                host.view.cacheDisplay(in: host.view.bounds, to: bitmap)
                try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(name + ".png"))
                captures.append(name)
            }
            layout()
            let initialCells = descendants(host.view).compactMap { $0 as? TranscriptCellView }.filter { !$0.isHidden }
            if initialCells.contains(where: { $0.rowID == "message:auth-failure" }) {
                guard let header = initialCells.first(where: { $0.rowID == "work:turn:auth" }),
                      let disclosure = descendants(header).compactMap({ $0 as? NSButton }).first(where: {
                          !$0.isHidden && !$0.attributedTitle.string.isEmpty
                      }) else { capture("diagnostic-expanded"); fail("native Work disclosure must be available") }
                disclosure.performClick(nil)
                workCollapseClicks += 1
                layout()
            }
            let cells = descendants(host.view).compactMap { $0 as? TranscriptCellView }.filter { !$0.isHidden }
            if !cells.contains(where: { $0.rowID == "work:turn:auth" }) {
                let table = model.focused.reading.table
                let readSize = table.scroll?.bounds ?? .zero
                capture("diagnostic-missing-work")
                fail("native collapsed Work header must be materialized; root=\(host.view.bounds) scroll=\(readSize) entries=\(table.entries.map(\.id)) visible=\(cells.compactMap(\.rowID))")
            }
            require(!cells.contains { $0.rowID == "message:auth-failure" || $0.rowID == "message:auth-tool" },
                    "failure details must stay inside the still-collapsed Work while banner remains outside")
            capture("authentication-collapsed")
            func checkStatusSpacing(_ notice: NSStackView, details: NSButton? = nil) {
                guard let status = notice.superview as? ConversationDetailStatusView else {
                    fail("缺少底部提示区域")
                }
                let lines = descendants(notice).compactMap { $0 as? NSTextField }
                    .filter { !$0.isHiddenOrHasHiddenAncestor }
                    .map { $0.convert($0.bounds, to: status) }
                guard let top = lines.map(\.maxY).max(), let bottom = lines.map(\.minY).min() else {
                    fail("底部提示缺少可见文字")
                }
                let upperGap = status.bounds.maxY - top
                let lowerGap = (details.map { $0.convert($0.bounds, to: status).minY } ?? bottom) - status.bounds.minY
                require(abs(upperGap - 10) <= 1 && abs(lowerGap - 10) <= 1,
                        "提示上下间距应各为 10 点，实际为 \(upperGap) 和 \(lowerGap)")
                if docked {
                    require(abs(status.convert(status.bounds, to: host.view).minY - host.view.bounds.minY) <= 1,
                            "输入框停靠在底部时提示应紧邻窗格边界")
                }
            }
            func checkStatusColumn() {
                let visible = descendants(host.view).filter { !$0.isHiddenOrHasHiddenAncestor }
                guard let banner = visible.compactMap({ $0 as? RuntimeRecoveryBanner }).first,
                      let work = visible.compactMap({ $0 as? TranscriptCellView }).first(where: { $0.rowID == "work:turn:auth" }),
                      let disclosure = work.subviews.first(where: { $0 is TranscriptDisclosureView && !$0.isHidden }),
                      let first = banner.arrangedSubviews.first(where: { !$0.isHidden }),
                      let details = descendants(banner).compactMap({ $0 as? NSButton }).first(where: { $0.title == "错误详情…" }),
                      let close = closeButtons().first else { fail("缺少工作过程或恢复提示控件") }
                checkStatusSpacing(banner, details: details)
                let column = disclosure.convert(disclosure.bounds, to: host.view)
                let left = column.minX
                let frame = banner.convert(banner.bounds, to: host.view)
                let icon = first.convert(first.bounds, to: host.view)
                let end = close.convert(close.bounds, to: host.view)
                require(details.alignmentRect(forFrame: details.frame).width <= details.intrinsicContentSize.width + 1,
                        "错误详情按钮不应拉伸到整列")
                require(abs(frame.minX - left) <= 1 && abs(frame.width - column.width) <= 1
                        && abs(icon.minX - left) <= 1 && icon.width <= 18 && abs(end.maxX - left - column.width) <= 2,
                        "恢复提示须对齐消息列，列 \(left) + \(column.width)，提示 \(frame)，图标 \(icon)，关闭 \(end)")
            }
            checkStatusColumn()
            if width == 1637 && !dark {
                window.setContentSize(NSSize(width: 360, height: 480))
                layout()
                capture("resized")
                checkStatusColumn()
                window.setContentSize(size)
                layout()
                checkStatusColumn()
                let scroll = model.focused.reading.table.scroll!
                scroll.autohidesScrollers = false
                layout()
                checkStatusColumn()
                scroll.autohidesScrollers = true
                layout()
                checkStatusColumn()
            }
            let candidates = closeButtons()
            let nativeButtons = descendants(host.view).compactMap { $0 as? NSButton }.map { button -> [String: Any] in
                ["title": button.attributedTitle.string, "label": button.accessibilityLabel() ?? "", "help": button.toolTip ?? "",
                 "frame": NSStringFromRect(button.convert(button.bounds, to: host.view))]
            }
            evidence.append(["tone": dark ? "dark" : "light", "width": width, "recoveryID": original.id,
                             "detail": original.detail ?? "", "active": original.active, "retry": "none", "workCollapsed": true,
                             "closeCandidates": candidates.count, "nativeWorkCollapse": workCollapseClicks, "nativeButtons": nativeButtons])
            try! JSONSerialization.data(withJSONObject: evidence, options: [.prettyPrinted, .sortedKeys]).write(to: directory.appendingPathComponent("recovery-check.json"))
            require(candidates.count == 1, "terminal banner must expose one native dismiss button and no stop/retry action")

            deliver(2, completed: true, retry: .recovered)
            layout()
            require(store.runtimeRecovery == nil && closeButtons().isEmpty,
                    "producer Recovered state must withdraw the old failure independently of a Store completion guard")
            if !dark && width == 900 { capture("completed-cleared") }
            deliver(3, newUser: true)
            layout()
            require(store.runtimeRecovery == nil && closeButtons().isEmpty, "new user turn must not inherit an earlier terminal error")
            deliver(4, noticeOnly: true)
            layout()
            require(store.runtimeRecovery == nil && closeButtons().isEmpty, "ordinary Notice must not create a failure banner")
            deliver(5, failureID: "auth-again")
            layout()
            guard let again = store.runtimeRecovery else { fail("new typed occurrence must become visible") }
            require(closeButtons().count == 1 && again.detail == detail && !again.active, "new authentication occurrence remains terminal")
            closeButtons()[0].performClick(nil)
            dismissedID = again.id
            dismissClicks += 1
            layout()
            require(closeButtons().isEmpty && store.runtimeRecovery == nil && !store.isStopping
                    && store.transcript.rows.contains { $0.message.id == again.messageId },
                    "native Ignore only hides the prompt, preserving failure data without invoking stop")
            let rebuilt = ConversationDetailStatusView(frame: .zero)
            _ = rebuilt.update(store: store, showingTranscript: true)
            require(rebuilt.isHidden, "the same dismissed failure must stay hidden when its status view is rebuilt")
            if docked || (!dark && width == 420) {
                capture("ignored")
                deliver(6, failureID: "auth-again", guestConnectionLost: true)
                layout()
                guard store.followUp.guestConnectionLost,
                      let notice = descendants(host.view).compactMap({ $0 as? ReadFailureView }).first(where: { !$0.isHiddenOrHasHiddenAncestor }) else {
                    fail("guest connection status must reach the view")
                }
                checkStatusSpacing(notice)
                let disconnectedRows = store.transcript.rows.map(\.id)
                capture("guest-disconnected")
                deliver(7, failureID: "auth-again")
                layout()
                require(!store.followUp.guestConnectionLost && store.transcript.rows.map(\.id) == disconnectedRows
                    && !descendants(host.view).contains { $0 is ReadFailureView && !$0.isHiddenOrHasHiddenAncestor },
                    "connection recovery withdraws the status without changing transcript rows")
                capture("guest-reconnected")
            }
            if docked || (!dark && (width == 420 || width == 1637)) {
                deliver(8, failureID: "retry", retry: .native, detailText: String(repeating: detail + " ", count: 6))
                layout()
                capture("retry")
                checkStatusColumn()
            }
            evidence[evidence.count - 1]["clearedOnCompleted"] = true
            evidence[evidence.count - 1]["clearedOnNewUser"] = true
            evidence[evidence.count - 1]["ordinaryNoticeIgnored"] = true
            evidence[evidence.count - 1]["nativeDismissed"] = true
            evidence[evidence.count - 1]["stopping"] = store.isStopping
            try! JSONSerialization.data(withJSONObject: evidence, options: [.prettyPrinted, .sortedKeys]).write(to: directory.appendingPathComponent("recovery-check.json"))
            require(device.transport == nil && !MacNativePersistenceGate.isEnabled && model.window == nil,
                    "recovery fixtures remain preview-only and cannot access runtime state")
            safe()
            window.contentViewController = nil
            store.close(); model.list.close()
        }
    }
    print("PASS runtime recovery: typed authentication failure outside collapsed Work, \(workCollapseClicks) native Work collapses, terminal/no retry, ordinary Notice, same-turn success/new user clearing, \(dismissClicks) native Ignore clicks without stop, \(captures.count) offscreen PNGs; no presentation, backend or model")
    exit(0)
}
@MainActor func runtimeResolutionNativeChecks(home: URL) -> Never {
    func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("FAIL E7 \(message)\n".utf8))
        exit(1)
    }
    func wait(_ message: String, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(4)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        if !condition() { fail(message) }
    }
    guard let outputPath = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else { fail("missing isolated output") }
    let output = URL(fileURLWithPath: outputPath)
    let tone = ProcessInfo.processInfo.environment["VELUNE_CHECK_RESOLUTION_APPEARANCE"] ?? "light"
    NSApp.appearance = NSAppearance(named: tone == "dark" ? .darkAqua : .aqua)
    guard NSApp.activationPolicy() == .prohibited && !NSApp.isActive else { fail("background activation policy") }
    let bin = output.appendingPathComponent("bin")
    try! FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
    let decoy = bin.appendingPathComponent("claude")
    try! Data("#!/bin/sh\nprintf '2.1.300\\n'\n".utf8).write(to: decoy)
    try! FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: decoy.path)
    let agent = home.appendingPathComponent("agent")
    let history = agent.appendingPathComponent("projects/resolution", isDirectory: true)
    try! FileManager.default.createDirectory(at: history, withIntermediateDirectories: true)
    let session = "00000000-0000-4000-8000-000000000007"
    let record: [String: Any] = ["type": "user", "uuid": "resolution-user", "parentUuid": NSNull(),
        "sessionId": session, "cwd": "/synthetic/resolution", "entrypoint": "cli", "timestamp": "2026-01-01T00:00:00Z",
        "message": ["role": "user", "content": "Readable local history"]]
    var line = try! JSONSerialization.data(withJSONObject: record)
    line.append(10)
    try! line.write(to: history.appendingPathComponent("\(session).jsonl"))
    let state = home.appendingPathComponent("resolution-state")
    let transport = Transport(stateDirectory: state, resourcesDirectory: Bundle.main.resourceURL!)
    let runtime = RuntimeInstance(id: "resolution-fixture", name: "E7 Resolution Fixture", typeId: .claudeCode,
                                  gatewayId: "default", settings: ["binary": home.appendingPathComponent("missing").path, "agentDir": agent.path])
    _ = try! transport.upsertRuntime(runtime)
    let configuration = state.appendingPathComponent("generic-config.json")
    let original = try! Data(contentsOf: configuration)
    let device = DeviceStore(transport: transport)
    device.start()
    wait("fixture runtime did not load") {
        device.hasExecutionCatalog && device.runtimeInstances.contains { $0.id == runtime.id } &&
            device.executableHealth[runtime.id] != nil
    }
    AuxiliaryWindows.shared.start(store: device)
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let browser = model.aggregated
    browser.rebuildSections()
    let read = browser.search(for: browser.filteredDevice)
    let list = SessionListViewController(window: model)
    let settings = AgentSettingsController(store: device)
    let (listView, listWindow) = EnvironmentCheckUI.host(list, width: 410, height: 430)
    let (settingsView, settingsWindow) = EnvironmentCheckUI.host(settings, width: 650, height: 430)
    wait("the window did not read the local history") {
        read.currentList && read.scopedList.results?.conversations.contains { $0.id == "\(runtime.id):\(session)" } == true
    }
    list.refresh()
    guard read.scopedList.failures.isEmpty, !list.snapshot.items.contains(where: {
        if case .deviceError = $0.content { return true }
        return false
    }) else {
        fail("the missing executable leaked into the successful history read")
    }
    listView.layoutSubtreeIfNeeded()
    settingsView.layoutSubtreeIfNeeded()
    let settingText = nativeCheckText(in: settingsView)
    let listText = nativeCheckText(in: listView)
    let status = EnvironmentCheckUI.find(NSView.self, in: settingsView) {
        $0.accessibilityIdentifier() == "runtime-health-resolution-fixture"
    }
    let recheck = EnvironmentCheckUI.button("runtime-health-redetect-resolution-fixture", in: settingsView)
    guard let problem = device.problems.first(where: { $0.activityKey?.hasPrefix("executable:") == true && $0.subject?.contains(runtime.name) == true && $0.resolvedAt == nil }) else {
        fail("missing device executable problem")
    }
    guard case .unavailable(.pinnedPathMissing(.binary, _), _, _, _, _)? = device.executableHealth[runtime.id],
          status != nil, recheck?.isEnabled == true else {
        fail("\(tone) fixture rendered without actionable runtime health; settings=\(settingText), list=\(listText)")
    }
    var clicks = 0
    func click(_ button: NSButton) {
        button.performClick(nil)
        clicks += 1
    }
    let panels = ProblemDetailWindows.shared
    panels.present(.init(store: device, device: runtime.name, problem: problem))
    guard let panel = panels.windowsForCheck.first(where: { panels.problemForCheck(in: $0)?.id == problem.id }),
          let detail = panel.contentView,
          let detect = EnvironmentCheckUI.button("history-open-and-redetect-resolution-fixture", in: detail) else {
        fail("the device problem must retain its detailed recovery actions")
    }
    try! panels.renderForCheck(panel, to: output.appendingPathComponent("runtime-detail.png"))
    click(detect)
    func applyCandidate() -> NSButton? {
        NSApp.windows.lazy
            .flatMap { window in window.contentView.map { nativeCheckViews($0) } ?? [] }
            .compactMap { $0 as? NSButton }.first {
                $0.accessibilityIdentifier() == "runtime-health-apply-candidate" &&
                    $0.isEnabled && $0.accessibilityHelp() == decoy.path
            }
    }
    wait("read-only detection did not show the eligible fixture candidate") { applyCandidate()?.isEnabled == true }
    guard (try! Data(contentsOf: configuration)) == original else { fail("detection changed configuration before confirmation") }
    guard let candidate = applyCandidate(), let preview = candidate.window?.contentView,
          nativeCheckText(in: preview).contains("2.1.300") else { fail("candidate version must be visible in settings") }
    for (name, view) in [("runtime-list", listView), ("runtime-candidates", preview)] {
        try! EnvironmentCheckUI.captureContent(view, to: output.appendingPathComponent(name + ".png"))
    }
    click(candidate)
    wait("the selected candidate was not saved") {
        device.runtimeInstances.first { $0.id == runtime.id }?.settings["binary"] == decoy.path &&
            device.historyFailures.allSatisfy { $0.runtimeId != runtime.id }
    }
    let saved = try! String(contentsOf: configuration, encoding: .utf8)
    guard saved.contains(decoy.path), clicks == 2 else { fail("incorrect persisted path or click count") }
    guard !listWindow.isVisible && !settingsWindow.isVisible && !NSApp.isActive else { fail("test presented a foreground window") }
    print("PASS E7 \(tone) local history stays readable, runtime resolution via problem detail, detection preserved the saved intent; native_clicks=\(clicks)")
    exit(0)
}

#endif
