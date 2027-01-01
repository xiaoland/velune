#if VELUNE_DEV_CHECKS
import AppKit
import Foundation
import VeluneBindings

@MainActor enum ListIntentEvalTiming {
    static var refresh: (snapshot: Double, apply: Double)?
    static var collect = false
}

@MainActor func runListIntentEval() {
    let baseline = ProcessInfo.processInfo.environment["VELUNE_LIST_EVAL_BASELINE"] == "1"
    let sampleCount = ProcessInfo.processInfo.environment["VELUNE_LIST_EVAL_SAMPLES"] == "20" ? 20 : 40
    func note(_ value: String) { FileHandle.standardError.write(Data((value + "\n").utf8)) }
    func fixture(_ store: DeviceStore, peer: Int, count: Int) {
        var browser = ConversationBrowser()
        browser.grouping = .runtime
        let rows: [ListedConversation] = (0..<count).map { index in
            let id = "fixture-\(peer)-\(index)"
            let runtime = index.isMultiple(of: 2) ? "synthetic-claude" : "synthetic-codex"
            let summary = ConversationSummary(id: id, title: .native(id), updatedAtUnixMs: Int64(index),
                createdAtUnixMs: Int64(count - index), runtimeId: runtime, cwd: "/synthetic/\(index % 4)",
                canRename: true, canDelete: true, parentConversationId: nil, nativeReadState: nil,
                initiator: index.isMultiple(of: 3) ? .agent : .human)
            return ListedConversation(conversation: summary, nativeId: id, agentsUri: nil,
                pinned: index.isMultiple(of: 83), unread: index.isMultiple(of: 5),
                archived: index.isMultiple(of: 19) && index > 0, project: "/synthetic/\(index % 4)", status: .read,
                moved: false, failed: index.isMultiple(of: 29),
                group: index.isMultiple(of: 83) ? .pinned : .runtime(runtimeId: runtime))
        }
        let groups = [ConversationGroupKey.pinned, .runtime(runtimeId: "synthetic-claude"), .runtime(runtimeId: "synthetic-codex")].map { key in
            let count = UInt32(rows.filter { !$0.archived && $0.group == key }.count)
            return ConversationGroup(key: key, name: nil, total: count, loaded: count, latestActivityUnixMs: nil, collapsed: false)
        }
        let runtimes = [RuntimeInstance(enabled: true, id: "synthetic-claude", name: "Fixture Claude", typeId: .claudeCode,
                            gatewayId: "fixture", settings: [:]),
                        RuntimeInstance(enabled: true, id: "synthetic-codex", name: "Fixture Codex", typeId: .codex166,
                            gatewayId: "fixture", settings: [:])]
        store.applyList(ConfigurationSnapshot(conversations: rows, conversationGroups: groups, conversationProjects: [],
            workingDirectoryProjects: [:], showsArchived: false, historyFailures: [], gateways: [],
            runtimeInstances: runtimes, runtimeTypes: [], modelTemplates: [],
            conversationBrowserLimits: ConversationBrowserLimits(page: 200, total: UInt32(count)),
            outlinePresentation: .popover, linkedConversationOpening: .currentTab,
            usageDisplay: .used, contextUsageDisplay: .used, conversationBrowserPreferences: browser.preferences,
            statusLine: [], providerImportTypes: [], protocols: [], selectedRuntimeInstanceId: nil, runtimeAvailability: defaultRuntimeAvailability(runtimes)))
    }
    let local = DeviceStore.preview()
    let remote = DeviceStore.preview(peerID: "synthetic-eval-peer")
    let model = ConversationWindowModel(application: local, kind: .workspace)
    let sidebar = SessionListViewController(window: model)
    let size = NSSize(width: 400, height: 650)
    let window = NSPanel(contentRect: NSRect(origin: NSPoint(x: 160, y: 160), size: size),
                         styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
    window.title = "Velune · Synthetic List Eval"
    window.contentViewController = sidebar
    window.contentMinSize = size
    window.setContentSize(size)
    window.hidesOnDeactivate = false
    let foreground = NSWorkspace.shared.frontmostApplication?.processIdentifier
    if ProcessInfo.processInfo.environment["VELUNE_LIST_EVAL_WINDOW"] == "1" {
        window.orderFrontRegardless()
        window.setContentSize(size)
    }
    sidebar.view.layoutSubtreeIfNeeded()
    defer { window.orderOut(nil) }
    defer {
        note("list_eval_focus unchanged=\(foreground == NSWorkspace.shared.frontmostApplication?.processIdentifier) active=\(NSApp.isActive) key=\(window.isKeyWindow)")
    }
    let devices = [AggregatedListModel.Device(peerID: nil, store: local, name: "Fixture Mac"),
        AggregatedListModel.Device(peerID: remote.peerID, store: remote, name: "Fixture Peer")]
    func action(_ submenu: String, _ title: String) -> () -> Void {
        let menu = NSMenu()
        sidebar.menus.populateFilter(menu)
        let items = menu.item(withTitle: submenu)!.submenu!
        let item = items.item(withTitle: title)!
        return {
            precondition(NSApp.sendAction(item.action!, to: item.target, from: item), "筛选菜单项无法执行")
        }
    }
    func sample(_ perform: () -> Void, name: String? = nil) -> Double {
        ListIntentEvalTiming.refresh = nil
        ListIntentEvalTiming.collect = name != nil
        defer { ListIntentEvalTiming.collect = false }
        let started = ProcessInfo.processInfo.systemUptime
        perform()
        let dispatched = ProcessInfo.processInfo.systemUptime
        var elapsed: Double?
        DispatchQueue.main.async {
            let beforeDraw = ProcessInfo.processInfo.systemUptime
            window.contentView?.layoutSubtreeIfNeeded()
            window.displayIfNeeded()
            let finished = ProcessInfo.processInfo.systemUptime
            elapsed = (finished - started) * 1000
            if let name {
                let refresh = ListIntentEvalTiming.refresh
                note("list_eval_segments \(name) action_ms=\((dispatched - started) * 1000) queued_view_ms=\((beforeDraw - dispatched) * 1000) draw_ms=\((finished - beforeDraw) * 1000) snapshot_ms=\(refresh?.snapshot ?? -1) apply_ms=\(refresh?.apply ?? -1)")
            }
        }
        let deadline = Date().addingTimeInterval(3)
        while elapsed == nil, Date() < deadline { _ = RunLoop.main.run(mode: .default, before: deadline) }
        guard let elapsed else { preconditionFailure("等待列表视图提交超时") }
        return elapsed
    }
    func report(_ name: String, _ count: Int, _ samples: [Double], incorrect: Int) {
        let ordered = samples.sorted()
        func at(_ percentile: Int) -> String {
            String(format: "%.3f", ordered[(ordered.count * percentile + 99) / 100 - 1])
        }
        note("list_eval case=\(name) rows=\(count) samples=\(ordered.count) p50_ms=\(at(50)) p95_ms=\(at(95)) max_ms=\(at(100)) over100=\(ordered.filter { $0 > 100 }.count) incorrect=\(incorrect)")
        note("list_eval_raw case=\(name) rows=\(count) values=\(samples)")
    }
    for total in [1000, 10000] {
        fixture(local, peer: 0, count: total / 2)
        fixture(remote, peer: 1, count: total / 2)
        model.aggregated.updateDevices(devices)
        var browser = model.listBrowser
        browser.grouping = .runtime
        browser.initiator = .all
        model.listBrowser = browser
        sidebar.refresh()
        window.contentView?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        let current = { sidebar.snapshot.sections.flatMap(\.conversations) }
        precondition(Set(current().map(\.runtimeID)).count == 2 && current().count > 0)
        if !baseline {
            precondition(sidebar.snapshot.sections.contains { section in
                let dates = section.conversations.compactMap(\.createdAtUnixMs)
                return dates != dates.sorted(by: >)
            }, "排序夹具必须能观察创建时间排序")
        }
        let viewport = sidebar.tableView.rows(in: sidebar.tableView.visibleRect).length
        if window.isVisible { precondition(viewport > 0, "合成窗口没有可见列表行") }
        note("list_eval_fixture rows=\(total) cached=\(local.conversations.count + remote.conversations.count) displayed=\(current().count) viewport=\(viewport) groups=\(sidebar.snapshot.sections.count) window=\(window.windowNumber)")
        let cases: [(String, () -> Void, () -> Void, () -> Bool)] = [
            ("regroup", action(L10n.text("分组"), ConversationBrowser.Grouping.project.title),
             action(L10n.text("分组"), ConversationBrowser.Grouping.runtime.title), {
                !sidebar.snapshot.sections.isEmpty && sidebar.snapshot.sections.allSatisfy {
                    switch $0.key { case .project, .pinned, .status(.attention): true; default: false }
                }
             }),
            ("initiator", action(L10n.text("发起者"), ConversationBrowser.InitiatorFilter.agent.title),
             action(L10n.text("发起者"), ConversationBrowser.InitiatorFilter.all.title), {
                let rows = current()
                return !rows.isEmpty
                    && rows.allSatisfy { $0.initiator == .agent || $0.group == .status(status: .attention) }
             }),
            ("agent", action(L10n.text("代理"), "Fixture Claude"), action(L10n.text("代理"), L10n.text("所有代理")), {
                let rows = current()
                return rows.contains { !$0.pinned && $0.runtimeID == "synthetic-claude" }
                    && rows.allSatisfy { $0.runtimeID == "synthetic-claude" || $0.group == .status(status: .attention) }
             }),
        ]
        for (name, perform, reset, check) in cases {
            var samples: [Double] = []
            var incorrect = 0
            for iteration in 0...sampleCount {
                let elapsed = sample(perform, name: iteration == 0 ? "case=\(name) rows=\(total)" : nil)
                let correct = check()
                if iteration == 0 {
                    note("list_eval_frame case=\(name) rows=\(total) window=\(window.windowNumber) sections=\(sidebar.snapshot.sections.count) displayed=\(current().count) active=\(NSApp.isActive)")
                    if window.isVisible { RunLoop.main.run(until: Date().addingTimeInterval(0.4)) }
                } else {
                    samples.append(elapsed)
                    if !correct { incorrect += 1 }
                }
                reset()
                sidebar.refresh()
            }
            report(name, total, samples, incorrect: incorrect)
            precondition(baseline || incorrect == 0, "首个列表快照与意图不符：\(name) \(total)")
        }
        if total == 10000, !baseline, window.isVisible {
            sidebar.tableView.scrollRowToVisible(120)
            window.displayIfNeeded()
            let visible = sidebar.tableView.rows(in: sidebar.tableView.visibleRect)
            guard visible.location != NSNotFound, let row = (visible.location..<NSMaxRange(visible)).first(where: {
                sidebar.item(at: $0)?.id.selection != nil
            }), let anchor = sidebar.item(at: row)?.id else { preconditionFailure("缺少补页前的可见会话") }
            let offset = sidebar.tableView.rect(ofRow: row).minY - sidebar.tableView.visibleRect.minY
            let previousRows = Set(current().map(\.id))
            note("list_eval_frame case=page_before rows=\(total) window=\(window.windowNumber) sections=\(sidebar.snapshot.sections.count) displayed=\(previousRows.count) active=\(NSApp.isActive)")
            RunLoop.main.run(until: Date().addingTimeInterval(0.4))
            let started = ProcessInfo.processInfo.systemUptime
            fixture(remote, peer: 1, count: total / 2 + 50)
            let deadline = Date().addingTimeInterval(3)
            while current().count <= previousRows.count, Date() < deadline {
                _ = RunLoop.main.run(mode: .default, before: deadline)
            }
            window.contentView?.layoutSubtreeIfNeeded()
            window.displayIfNeeded()
            let elapsed = (ProcessInfo.processInfo.systemUptime - started) * 1000
            guard let next = sidebar.snapshot.rowIndex[anchor] else { preconditionFailure("补页丢失滚动锚点") }
            let drift = abs(sidebar.tableView.rect(ofRow: next).minY - sidebar.tableView.visibleRect.minY - offset)
            let after = current()
            let ids = Set(after.map(\.id))
            precondition(previousRows.isSubset(of: ids) && ids.count == after.count && ids.count > previousRows.count)
            precondition(drift < 1, "补页使滚动锚点移动了 \(drift) 点")
            note("list_eval_page rows=\(total) before=\(previousRows.count) after=\(ids.count) anchor_drift_pt=\(drift) apply_ms=\(elapsed)")
            note("list_eval_frame case=page_after rows=\(total) window=\(window.windowNumber) sections=\(sidebar.snapshot.sections.count) displayed=\(ids.count) active=\(NSApp.isActive)")
            RunLoop.main.run(until: Date().addingTimeInterval(1.2))
            let renamed = "fixture-0-0"
            local.directory.renamePreview(renamed, title: "Renamed fixture")
            model.aggregated.rebuildSections()
            precondition(model.aggregated.sections.flatMap(\.conversations).contains {
                $0.id == renamed && $0.title == "Renamed fixture"
            }, "列表源内更新标题后必须丢弃旧投影输入")
            note("list_eval_local_edit cache_invalidated=true")
        }
    }
}
#endif
