#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func sessionListPerformanceChecks() -> Never {
    func emit(_ line: String) { FileHandle.standardOutput.write(Data((line + "\n").utf8)) }
    func fail(_ phase: String) -> Never { emit("BENCH FAIL " + phase); exit(1) }
    let app = NSApplication.shared
    guard Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true else { fail("background-bundle") }
    _ = app.setActivationPolicy(.prohibited)
    guard app.activationPolicy() == .prohibited, !app.isActive else { fail("activation-policy") }
    guard let path = ProcessInfo.processInfo.environment["VELUNE_SIDEBAR_BENCH_INPUT"] else { fail("missing-input") }
    let input = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL.resolvingSymlinksInPath()
    let temporary = URL(fileURLWithPath: "/tmp", isDirectory: true).standardizedFileURL.resolvingSymlinksInPath()
    guard input.path.hasPrefix(temporary.path + "/velune-wave1-realdata-"), input.lastPathComponent == "input" else {
        fail("input-directory")
    }
    MacNativePersistenceGate.close()
    let device = DeviceStore.preview()
    let ids: [String]
    let project: ConversationProject?
    do {
        let telemetry = try ClientTelemetry(home: MacExecutionContext.admitted.stateDirectory, platform: "macos", localLogs: false)
        let application = try VeluneApplication.openWithTelemetry(
            options: .init(homeDirectory: input.path, resourcesDirectory: Bundle.main.resourceURL!.path), telemetry: telemetry.binding)
        defer { try? application.shutdown() }
        let list = try application.list()
        device.applyList(list)
        let listed = list.conversations.suffix(6)
        let template = device.previewSnapshots["sample-0"]!
        var histories = 0
        for row in listed {
            if let result = try? application.snapshot(runtimeId: row.conversation.runtimeId, conversationId: row.conversation.id),
               let snapshot = result.snapshot {
                histories += 1
                device.keepPreviewSnapshot(BindingMapping.snapshot(snapshot))
            } else {
                var snapshot = template
                snapshot.conversation = BindingMapping.listed(row)
                device.keepPreviewSnapshot(snapshot)
            }
        }
        ids = listed.map(\.conversation.id)
        project = list.conversationProjects.first
        emit("BENCH input conversations=\(list.conversations.count) groups=\(list.conversationGroups.count) projects=\(list.conversationProjects.count) histories=\(histories)")
    } catch { fail("open-list") }
    guard ids.count >= 4 else { fail("workload") }

    func run(_ seconds: TimeInterval) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
        guard app.activationPolicy() == .prohibited, !app.isActive,
              app.windows.allSatisfy({ !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow }) else { fail("foreground") }
    }

    func listView(in view: NSView) -> SessionListTableView? {
        if let table = view as? SessionListTableView { return table }
        return view.subviews.lazy.compactMap { listView(in: $0) }.first
    }

    for (name, double, right, far) in [
        ("double", true, false, false), ("single", false, false, false),
        ("double-right", true, true, false), ("far", true, false, true),
    ] {
        let model = ConversationWindowModel(application: device, kind: .workspace)
        model.start(.open(WindowSeed(conversationID: ids[0])))
        model.openInNewTab(model.application.address(of: ids[1]))
        if double {
            model.split(.horizontal, opening: model.application.address(of: ids[2]))
            model.openInNewTab(model.application.address(of: ids[3]))
        }
        if !far {
            model.openInNewTab()
            if let project {
                model.focused.store.setUnsentProjectSelection(.init(id: .device(peerID: nil, key: project.path), name: "benchmark"),
                                                              cwd: nil, native: nil)
            }
        } else {
            model.openInNewTab(model.application.address(of: ids[5]))
        }
        if right { model.tools.move(.outline, to: .docked(.right)) }
        let size = NSSize(width: 1240, height: 780)
        let host = NSWindow(contentRect: NSRect(origin: .zero, size: size),
                            styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
        host.isReleasedWhenClosed = false
        host.isRestorable = false
        let shell = WorkspaceShell(window: host, model: model, previewEmpty: false)
        host.setContentSize(size)
        let split = shell.split
        for _ in 0..<8 { split.view.layoutSubtreeIfNeeded(); run(0.05) }
        guard let table = listView(in: split.sidebarItem.viewController.view),
              let list = table.controller, table.numberOfRows > 45 else { fail("native-list") }
        emit("BENCH mounted \(name) rows=\(table.numberOfRows) panes=\(model.panes.count) tabs=\(model.tabCount) right=\(right)")
        let target = far ? list.revealTarget() : nil
        if far, target == nil { fail("reveal-target") }
        split.animateOffscreenForCheck = true
        var pre: [Double] = [], mid: [Double] = [], post: [Double] = []
        var woke = CACurrentMediaTime()
        var started = false
        var moving = false
        let wake = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.afterWaiting.rawValue, true, CFIndex.min) { _, _ in
            MainActor.assumeIsolated {
                woke = CACurrentMediaTime()
                moving = WorkspaceSplitController.areasMoving(in: host)
            }
        }
        let rest = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.beforeWaiting.rawValue, true, CFIndex.max) { _, _ in
            MainActor.assumeIsolated {
                let ms = (CACurrentMediaTime() - woke) * 1000
                if moving || WorkspaceSplitController.areasMoving(in: host) { mid.append(ms) }
                else if started { post.append(ms) } else { pre.append(ms) }
            }
        }
        for round in 1...4 {
            if let target, let index = list.snapshot.rowIndex[target] {
                let clip = list.scrollView.contentView
                let farY = index > table.numberOfRows / 2 ? 0 : table.bounds.maxY - clip.bounds.height
                clip.scroll(to: NSPoint(x: 0, y: farY))
                list.scrollView.reflectScrolledClipView(clip)
            }
            for collapse in [true, false] {
                run(0.12)
                pre = []; mid = []; post = []; started = false; moving = false
                ShellMotionUpdates.counts = [:]
                let updates = list.structuralUpdates
                split.willAnimateForCheck = {
                    pre.append((CACurrentMediaTime() - woke) * 1000)
                    started = true
                }
                CFRunLoopAddObserver(CFRunLoopGetMain(), wake, .commonModes)
                CFRunLoopAddObserver(CFRunLoopGetMain(), rest, .commonModes)
                woke = CACurrentMediaTime()
                split.toggleSidebar(nil)
                run(0.70)
                CFRunLoopRemoveObserver(CFRunLoopGetMain(), wake, .commonModes)
                CFRunLoopRemoveObserver(CFRunLoopGetMain(), rest, .commonModes)
                guard split.sidebarItem.isCollapsed == collapse, !mid.isEmpty, !post.isEmpty,
                      list.structuralUpdates == updates else { fail("animation") }
                if !collapse, let target, let index = list.snapshot.rowIndex[target],
                   !table.visibleRect.contains(table.rect(ofRow: index)) { fail("far-row") }
                emit(String(format: "BENCH %@ %@ %d pre=%.2f mid=%.2f post=%.2f structural=0 scroll=%d",
                            name, collapse ? "collapse" : "expand", round, pre.max() ?? 0, mid.max() ?? 0, post.max() ?? 0,
                            ShellMotionUpdates.counts?[.nativeScroll] ?? 0))
                ShellMotionUpdates.counts = nil
            }
        }
        split.willAnimateForCheck = nil
        model.noteWindowClosed()
        model.detached.closeAll()
        host.toolbar = nil
        host.contentViewController = nil
        host.close()
        withExtendedLifetime(shell) {}
    }
    emit("BENCH PASS")
    exit(0)
}
#endif
