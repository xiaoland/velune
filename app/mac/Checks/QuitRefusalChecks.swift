#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

/// An agent that never answers holds a list read for its whole startup timeout.
@MainActor
private func checkQuitIgnoresSlowListRead(_ store: DeviceStore) {
    let gate = DispatchSemaphore(value: 0)
    var listFinished = false, assessed = false
    store.browse({ gate.wait(); throw TransportError.unavailable }, source: "synthetic slow list") { _ in listFinished = true }
    store.shutdownImpact { _ in assessed = true }
    let deadline = Date().addingTimeInterval(2)
    while !assessed, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    let assessedInTime = assessed
    gate.signal()
    while !listFinished { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    guard assessedInTime else {
        FileHandle.standardError.write(Data("FAIL quit waited for a list read\n".utf8))
        exit(1)
    }
    print("PASS quit does not wait for a list read")
}

@MainActor
func quitRefusalChecks() -> Never {
    let app = NSApplication.shared as! QuitCheckApplication
    precondition(app.activationPolicy() == .prohibited && !app.isActive)

    do {
        let context = try MacExecutionContext.application()
        let bundle = Bundle.main
        let state = context.stateDirectory
        guard context.isDevelopment,
              let checkPath = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"],
              let resources = bundle.resourceURL, let identifier = bundle.bundleIdentifier,
              state.path == URL(fileURLWithPath: checkPath, isDirectory: true)
                  .appendingPathComponent("state", isDirectory: true)
                  .standardizedFileURL.resolvingSymlinksInPath().path else {
            preconditionFailure("退出检查需要专用的合成状态目录")
        }
        let ledger = state.appendingPathComponent("restart-resume-turns.json")
        let fixture = state.deletingLastPathComponent()
        let release = fixture.appendingPathComponent("codex-turn-release")
        let transport = Transport(stateDirectory: state, resourcesDirectory: resources)
        try transport.prepareForLaunch()
        let store = DeviceStore(transport: transport)
        let observations = QuitCheckObservations()
        let delegate = VeluneApplicationDelegate(store: store, presenter: { confirmation, choose in
            precondition(!app.isActive)
            observations.confirmation = confirmation
            observations.choose = choose
            observations.onPrompt?(confirmation, choose)
        }, dismisser: {
            observations.dismissals += 1
        }, revealer: { windows in
            observations.revealed.append(contentsOf: windows)
        })
        AuxiliaryWindows.shared.start(store: store)
        app.delegate = delegate
        let menus = ApplicationMenus(auxiliary: .shared)
        menus.install(on: app)
        app.finishLaunching()
        try checkQuitWorkList(in: fixture)
        checkQuitIgnoresSlowListRead(store)

        let fail: @MainActor @Sendable (String) -> Never = { detail in
            chflags(ledger.path, 0)
            try? Data().write(to: release)
            FileHandle.standardError.write(Data("FAIL quit refusal: \(detail)\n".utf8))
            exit(1)
        }

        @MainActor func request(_ completion: @escaping @MainActor @Sendable (Int32, String) -> Void) {
            let helper = bundle.bundleURL.appendingPathComponent("Contents/Helpers/velune-quit")
            let client = Process()
            client.executableURL = URL(fileURLWithPath: "/usr/bin/sandbox-exec")
            client.arguments = ["-p", "(version 1) (allow default) (deny appleevent-send)",
                                helper.path, identifier, bundle.bundlePath]
            client.standardOutput = FileHandle.standardOutput
            let errors = Pipe()
            client.standardError = errors
            client.terminationHandler = { child in
                let code = child.terminationStatus
                let detail = String(decoding: errors.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
                DispatchQueue.main.async { completion(code, detail) }
            }
            do { try client.run() }
            catch { fail(error.localizedDescription) }
        }

        let cancelFromMenu: @MainActor @Sendable () -> Void = {
            guard let menu = app.mainMenu?.items.first?.submenu else { fail("缺少 Velune 菜单") }
            menus.menuNeedsUpdate(menu)
            guard let cancel = menu.items.first(where: { $0.title == L10n.text("取消自动退出") }),
                  !cancel.isHidden, cancel.isEnabled else { fail("菜单缺少取消自动退出") }
            menu.performActionForItem(at: menu.index(of: cancel))
            menus.menuNeedsUpdate(menu)
            guard cancel.isHidden, app.dockTile.badgeLabel != L10n.text("待退出"), !delegate.isWaitingToQuit else {
                fail("菜单取消应清理退出请求和角标")
            }
        }

        let performCommandQ: @MainActor @Sendable () -> Void = {
            guard let menu = app.mainMenu?.items.first?.submenu,
                  let quit = menu.items.first(where: { $0.keyEquivalent == "q" }) else { fail("缺少 ⌘Q 菜单项") }
            menu.performActionForItem(at: menu.index(of: quit))
        }

        @MainActor func checkBusyChoice() throws {
            let codex = fixture.appendingPathComponent("codex")
            let agent = fixture.appendingPathComponent("codex-agent", isDirectory: true)
            let entered = fixture.appendingPathComponent("codex-turn-entered")
            let prompt = "queue quit check"
            let title = "合成退出会话"
            guard let harnessHome = context.harnessUserHome else { fail("缺少合成用户目录") }
            try FileManager.default.createDirectory(at: agent, withIntermediateDirectories: true)
            try Data(prompt.utf8).write(to: fixture.appendingPathComponent("block-codex-turn"))
            _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: "codex", name: "Synthetic Codex",
                typeId: .codex166, gatewayId: "default",
                settings: ["binary": codex.path, "agentDir": agent.path, "nodeBinary": "/bin/sh"]),
                execution: RuntimeExecution(transport: .local, home: .existing(path: harnessHome.path), remoteResourcesDirectory: nil))
            let submission = TurnSubmission(runtimeID: "codex", selection: nil,
                turn: ComposedTurn(text: prompt, effort: nil, permissionMode: nil, attachments: []))
            let created = try transport.withApplication("quitCheck", .writes, .send) {
                try $0.createConversation(runtimeId: "codex", cwd: fixture.path, selection: nil)
            }
            guard let id = created.snapshot?.conversation.id else { fail("缺少合成会话") }
            _ = try transport.renameConversation(runtimeID: "codex", conversationID: id, title: title)
            DispatchQueue.global().async {
                do { _ = try transport.send(submission, to: .conversation(sourceRuntimeID: "codex", id: id)) }
                catch { DispatchQueue.main.async { fail("合成轮次失败") } }
            }
            let deadline = Date().addingTimeInterval(5)
            while !FileManager.default.fileExists(atPath: entered.path) {
                guard Date() < deadline else { fail("合成轮次未进入回执等待") }
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
            observations.confirmation = nil
            request { status, detail in
                let noticeDeadline = Date().addingTimeInterval(2)
                while observations.confirmation == nil, Date() < noticeDeadline {
                    RunLoop.main.run(until: Date().addingTimeInterval(0.01))
                }
                guard status == 1, detail.contains("正在等待工作完成后退出"), delegate.isWaitingToQuit,
                      app.dockTile.badgeLabel != nil else {
                    fail("只有受保护的回执时应等待，并向退出助手报告状态")
                }
                guard let notice = observations.confirmation, notice.actions == [.cancelQuit],
                      notice.detail.split(separator: "\n").count >= 2, notice.detail.contains("自动退出") else {
                    fail("只有受保护的回执时，用户按 ⌘Q 后必须看到等待提示，写明在等什么并可取消退出（提示：\(observations.confirmation.map { "\($0.actions)：\($0.detail)" } ?? "无")）")
                }
                guard let chooseNotice = observations.choose else { fail("等待提示缺少回调") }
                // Render the production alert offscreen so its appearance is reviewable without activating the app.
                let rendered = TerminationAlert.makeAlert(notice)
                rendered.icon = Bundle.main.image(forResource: "Velune")
                rendered.layout()
                if let view = rendered.window.contentView, let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) {
                    view.cacheDisplay(in: view.bounds, to: bitmap)
                    if let png = bitmap.representation(using: .png, properties: [:]) {
                        try? png.write(to: fixture.appendingPathComponent("waiting-notice.png"))
                    }
                }
                // The notification router republishes its attention count on every conversation update.
                DockBadge.shared.attentionCount = 2
                guard app.dockTile.badgeLabel == L10n.text("待退出") else {
                    fail("等待退出时会话提醒更新不应清掉 Dock 的待退出角标（角标 \(app.dockTile.badgeLabel ?? "nil")）")
                }
                chooseNotice(.cancelQuit)
                guard !delegate.isWaitingToQuit, observations.dismissals >= 1,
                      app.dockTile.badgeLabel != L10n.text("待退出") else {
                    fail("在等待提示里取消退出应走同一条取消路径：清除等待、关闭提示和角标（等待 \(delegate.isWaitingToQuit)，关闭 \(observations.dismissals) 次）")
                }
                guard app.dockTile.badgeLabel == "2" else {
                    fail("取消退出后 Dock 角标应恢复会话提醒数（角标 \(app.dockTile.badgeLabel ?? "nil")）")
                }
                DockBadge.shared.attentionCount = 0
                guard (try? transport.shutdownImpact()?.blockingFailure) != nil else {
                    fail("取消后应保留应用和在途回执")
                }
                print("PASS protected reply shows a waiting notice that cancels the quit")

                do {
                    try Data().write(to: release)
                    let deadline = Date().addingTimeInterval(5)
                    while (try transport.shutdownImpact()?.stoppingWorkCount) != 0 {
                        guard Date() < deadline else { fail("受保护轮次未结束") }
                        RunLoop.main.run(until: Date().addingTimeInterval(0.01))
                    }
                    let active = TurnSubmission(runtimeID: "codex", selection: nil,
                        turn: ComposedTurn(text: "original turn", effort: nil, permissionMode: nil, attachments: []))
                    _ = try transport.send(active, to: .conversation(sourceRuntimeID: "codex", id: id))
                    let activeDeadline = Date().addingTimeInterval(5)
                    while (try transport.shutdownImpact()?.affectedWork.contains { $0.kind == .turn }) != true {
                        guard Date() < activeDeadline else { fail("合成轮次未进入运行状态") }
                        RunLoop.main.run(until: Date().addingTimeInterval(0.01))
                    }
                } catch { fail("无法启动合成轮次 \(error.localizedDescription)") }

                let library = ResourceLibraryModel.shared(for: store)
                let draftKey = LibrarySelection.newResource(.userInstructions)
                let draftName = "合成资源草稿"
                var draft = TemplateDraft(kind: .userInstructions)
                draft.name = draftName
                library.drafts[draftKey] = draft
                let beforeSystem = app.replies.count
                _ = delegate.simulateSystemQuit(app, reason: OSType(kAEReallyLogOut))
                let systemDeadline = Date().addingTimeInterval(5)
                while app.replies.count == beforeSystem, Date() < systemDeadline {
                    RunLoop.main.run(until: Date().addingTimeInterval(0.01))
                }
                let libraryWindow = AuxiliaryWindows.shared.restore(AuxiliaryWindows.Kind.resourceLibrary.windowIdentifier)
                guard app.replies.count == beforeSystem + 1, app.replies.last == false,
                      libraryWindow != nil, observations.revealed.contains(where: { $0 === libraryWindow }) else {
                    fail("注销时有未保存草稿应取消退出，并把持有草稿的窗口带到前台（回执 \(app.replies)，带出 \(observations.revealed.count) 个窗口）")
                }
                app.discardLastReply()
                print("PASS system logout with an unsaved draft is refused and reveals the draft window")
                observations.onPrompt = { confirmation, choose in
                    guard app.replies == [false], confirmation.detail.contains(title), confirmation.detail.contains(draftName),
                          confirmation.actions.contains(.wait), confirmation.actions.contains(.stop) else {
                        fail("首次 ⌘Q 应等待用户决定，并显示会停止的工作和未保存草稿（回执 \(app.replies)，选项 \(confirmation.actions)：\(confirmation.detail)）")
                    }
                    choose(.wait)
                    RunLoop.main.perform(inModes: [.default]) { MainActor.assumeIsolated {
                        guard app.replies == [false, false], delegate.isWaitingToQuit else {
                            fail("完成后退出应只回复一次，并让应用回到普通事件循环")
                        }
                        cancelFromMenu()
                        guard app.replies == [false, false] else {
                            fail("菜单取消应保留唯一一次 AppKit 回执")
                        }
                        observations.onPrompt = { confirmation, choose in
                            guard app.replies == [false, false], confirmation.detail.contains(title), confirmation.detail.contains(draftName) else {
                                fail("菜单取消后再次 ⌘Q 应打开新确认，并保留工作和草稿（回执 \(app.replies)：\(confirmation.detail)）")
                            }
                            print("PASS cancel in the menu keeps one AppKit reply and lets Command-Q open a new confirmation")
                            observations.onPrompt = { _, _ in fail("等待期间意外打开新的确认") }
                            choose(.wait)
                            let before = delegate.quitAssessmentCount
                            DispatchQueue.main.asyncAfter(deadline: .now() + 2.2) {
                                guard delegate.isWaitingToQuit, app.replies == [false, false, false],
                                      delegate.quitAssessmentCount == before else {
                                    fail("没有退出影响变化时，等待不应定时重读或额外回复 AppKit（回执 \(app.replies)，评估 \(delegate.quitAssessmentCount - before) 次）")
                                }
                                print("PASS waiting for quit performs no timed impact reads")
                                library.drafts.removeValue(forKey: draftKey)
                                DispatchQueue.main.async {
                                    guard delegate.isWaitingToQuit, delegate.quitAssessmentCount == before + 1 else {
                                        fail("丢弃草稿应只重新评估一次，并继续等待轮次结束（评估 \(delegate.quitAssessmentCount - before) 次）")
                                    }
                                    print("PASS discarding a local draft reassesses the waiting request once")
                                    observations.releaseTime = .now
                                    do {
                                        guard let target = try transport.snapshot(runtimeID: "codex", conversationID: id).snapshot?.stopTarget else {
                                            fail("合成轮次缺少停止目标")
                                        }
                                        _ = try transport.cancelObserved(runtimeID: "codex", conversationID: id, stopTarget: target)
                                    } catch { fail("无法结束合成轮次") }
                                }
                            }
                        }
                        performCommandQ()
                    } }
                }
                RunLoop.main.perform {
                    MainActor.assumeIsolated { performCommandQ() }
                }
            }
        }

        let exitObserver = NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification,
                                                                  object: app, queue: nil) { _ in
            MainActor.assumeIsolated {
                do {
                    let impact = try transport.shutdownImpact()
                    guard let released = observations.releaseTime, impact == nil, app.replies == [false, false, false, true] else {
                        fail("必须等在途工作结束并关闭核心后才能退出 AppKit（回执 \(app.replies)）")
                    }
                    let elapsed = released.duration(to: .now)
                    guard elapsed < .seconds(5) else { fail("受保护回执解除后未及时退出") }
                    print("PASS finish and quit terminates the application after the protected reply in \(elapsed)")
                } catch { fail("退出时核心仍在响应") }
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 45) { fail("检查超时") }
        request { status, detail in
            guard status == 1, detail.contains("退出请求未送达"), detail.contains("从 Velune 菜单退出"),
                  observations.confirmation == nil else {
                fail("应报告本机退出入口不可用（helper 状态 \(status)：\(detail.prefix(300))）")
            }
            print("PASS missing endpoint explains delivery failure and recovery")
            do {
                try Data(#"{"schemaVersion":2,"createdAtUnixMs":0,"turns":[]}"#.utf8).write(to: ledger)
                guard chflags(ledger.path, UInt32(UF_IMMUTABLE)) == 0 else { fail("无法锁定合成账本") }
                try delegate.startLocalQuit {
                    request { status, detail in
                        guard status == 1, let confirmation = observations.confirmation,
                              confirmation.title == "Velune 无法退出",
                              confirmation.detail.contains("清除重启续跑账本"), detail.contains(confirmation.detail),
                              confirmation.actions == [.retry, .cancel], let choose = observations.choose else {
                            fail("关闭失败应展示原因，并提供取消或重试")
                        }
                        guard chflags(ledger.path, 0) == 0 else { fail("无法解锁合成账本") }
                        guard app.replies.isEmpty else { fail("关闭失败时应等用户选择后再回复 AppKit（回执 \(app.replies)）") }
                        choose(.cancel)
                        // Later expectations count this reply first: every AppKit request gets exactly one.
                        guard app.replies == [false] else { fail("取消关闭失败应只回复 AppKit 一次（回执 \(app.replies)）") }
                        print("PASS idle shutdown failure reaches the confirmation and the script with a retry choice")
                        do { try checkBusyChoice() }
                        catch { fail(error.localizedDescription) }
                    }
                }
            } catch { fail(error.localizedDescription) }
        }
        withExtendedLifetime((delegate, store, exitObserver)) { app.run() }
        fail("AppKit 事件循环意外结束")
    } catch {
        FileHandle.standardError.write(Data("FAIL quit refusal setup: \(error.localizedDescription)\n".utf8))
        exit(1)
    }
}

@MainActor private final class QuitCheckObservations {
    var confirmation: TerminationConfirmation?
    var choose: TerminationCoordinator.Choose?
    var onPrompt: TerminationCoordinator.Presenter?
    var releaseTime: ContinuousClock.Instant?
    var dismissals = 0
    var revealed: [NSWindow] = []
}

@MainActor final class QuitCheckApplication: NSApplication {
    private(set) var replies: [Bool] = []

    func discardLastReply() { _ = replies.popLast() }

    override func reply(toApplicationShouldTerminate shouldTerminate: Bool) {
        replies.append(shouldTerminate)
        super.reply(toApplicationShouldTerminate: shouldTerminate)
    }
}

/// Exercise the real AppKit alert, including long lists that used to silently
/// drop all but the first three entries and repeated rows from a single turn.
@MainActor private func checkQuitWorkList(in directory: URL) throws {
    func item(_ id: Int, _ title: String, _ kind: ShutdownWorkKind,
              terminals: UInt32 = 0, source: ShutdownTurnSource? = nil) -> ShutdownWork {
        let context = ShutdownSession(runtimeName: "Codex", detaches: false, resumable: false,
                                      turnSource: source, terminalCount: terminals)
        return ShutdownWork(session: context, kind: kind, id: "fixture-\(id)", title: title)
    }
    let first = "检查项目配置"
    let items = [
        item(1, first, .backgroundTask, terminals: 2, source: .previousCollaboration),
        item(2, "整理发布说明", .backgroundTask, terminals: 1, source: .previousCollaboration),
        item(3, "核对 Android 客户端的会话导航和消息操作间距", .turn, source: .collaboration),
        item(3, "核对 Android 客户端的会话导航和消息操作间距", .backgroundTask, terminals: 1)
    ]
    let group = [item(3, items[2].title!, .interaction)]
    let additional = (4...10).map { item($0, "\(first) \($0)", .turn, source: .scheduled) }
    for (name, work, count) in [("sessions", items, 3), ("many", items + group + additional, 10)] {
        let impact = ShutdownImpact(affectedWork: work, stoppingWorkCount: UInt32(count),
                                    resumableStoppingWorkCount: 0, nonRestorableStoppingQueuedMessageCount: 0,
                                    detachingWorkCount: 0, detachingQueuedMessageCount: 0,
                                    detachingPendingInteractionCount: 0)
        guard let prompt = TerminationConfirmation(impact: impact, unsaved: []) else {
            preconditionFailure("合成的本机工作被漏掉")
        }
        let alert = TerminationAlert.makeAlert(prompt)
        // A prohibited app has no Dock icon. Use the one shipped in this bundle.
        alert.icon = Bundle.main.image(forResource: "Velune")
        alert.layout()
        guard let view = alert.window.contentView, let details = alert.accessoryView,
              let toggle = details.subviews.compactMap({ $0 as? NSButton }).first else {
            preconditionFailure("缺少退出详情入口")
        }
        view.layoutSubtreeIfNeeded()
        let compact = view.bounds.size
        func checkTextButton(_ title: String) {
            let control = toggle.convert(toggle.bounds, to: view)
            precondition(toggle.title == title && toggle.image == nil, "详情入口只显示文字")
            precondition(abs(control.midX - view.bounds.midX) <= 0.5 && control.width >= toggle.fittingSize.width,
                         "详情按钮应始终居中并完整显示")
        }
        checkTextButton(L10n.text("展开详情"))
        precondition(details.subviews.allSatisfy { !($0 is NSScrollView) }, "首屏应只显示退出后果")
        if count == 3 {
            precondition(prompt.summary.contains(L10n.text("1 个 MCP 轮次")))
            precondition(prompt.summary.contains(L10n.text("{value} 个后台终端", 4)))
            try capture("default")
        }
        toggle.performClick(nil)
        guard let scroll = details.subviews.compactMap({ $0 as? NSScrollView }).first,
              let document = scroll.documentView as? NSStackView else { preconditionFailure("无法展开退出清单") }
        checkTextButton(L10n.text("收起详情"))
        precondition(view.bounds.width == compact.width && view.bounds.height > compact.height,
                     "展开会话应只增加高度")
        view.layoutSubtreeIfNeeded()
        precondition(prompt.rows.count == count && prompt.rows.first?.title == first)
        precondition(prompt.rows[0].status.contains(L10n.text("{value} 个后台终端", 2)))
        precondition(prompt.rows[0].status.contains(L10n.text("MCP 轮次已结束")))
        precondition(prompt.rows[2].status.contains(L10n.text("MCP 轮次进行中")))
        precondition(prompt.rows[2].status.contains(L10n.text("1 个后台终端")))
        let visible = document.visibleRect
        let lines = document.arrangedSubviews.filter { !($0 is NSBox) }
        precondition(lines.count == count && lines.allSatisfy { $0.frame.height > 0 && $0.frame.width > 0 })
        precondition(visible.intersects(lines[0].frame), "退出清单应从第一项开始")
        if count == 3 {
            precondition(lines[2].frame.height > lines[0].frame.height, "长会话名应换行，不能在首行就截断")
        }
        if count > 3 {
            precondition(prompt.rows[2].status.contains(L10n.text("等待回复的请求")))
            precondition(prompt.detail.contains("\(first) 10"))
            precondition(scroll.hasVerticalScroller && !visible.intersects(lines.last!.frame))
            let shown = lines.filter { visible.intersects($0.frame) }
            precondition(shown.count >= 3 && shown.allSatisfy { visible.contains($0.frame) },
                         "首次展开时可见的会话都应完整显示")
        } else {
            precondition(visible.intersects(lines.last!.frame), "三项工作应同时可见")
        }
        func capture(_ suffix: String) throws {
            guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
                preconditionFailure("退出清单未能绘制")
            }
            view.cacheDisplay(in: view.bounds, to: bitmap)
            try bitmap.representation(using: .png, properties: [:])?.write(to: directory.appendingPathComponent("quit-\(suffix).png"))
        }
        try capture(name)
        if scroll.hasVerticalScroller {
            let buttonFrames = alert.buttons.map { $0.convert($0.bounds, to: view) }
            document.scrollToVisible(lines.last!.frame)
            view.layoutSubtreeIfNeeded()
            precondition(alert.buttons.map { $0.convert($0.bounds, to: view) } == buttonFrames &&
                         buttonFrames.allSatisfy(view.bounds.contains), "滚动时退出操作应保持可见")
            precondition(document.visibleRect.intersects(lines.last!.frame), "最后一个会话不可达")
            try capture("end")
        }
        toggle.performClick(nil)
        view.layoutSubtreeIfNeeded()
        checkTextButton(L10n.text("展开详情"))
        precondition(view.bounds.size == compact, "收起后应恢复原来的确认框尺寸")
    }
    print("PASS quit groups sessions and exposes the last affected session")
}
#endif
