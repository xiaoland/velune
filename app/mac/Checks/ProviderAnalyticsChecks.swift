#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func providerAnalyticsOffscreenChecks() -> Never { runNativeAnalyticsChecks(capture: true) }
@MainActor func analyticsCoreEndToEndChecks() -> Never { runNativeAnalyticsChecks(capture: false) }

@MainActor
private func runNativeAnalyticsChecks(capture: Bool) -> Never {
    let app = NSApplication.shared
    _ = app.setActivationPolicy(.prohibited)
    let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let manager = FileManager.default
    guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else {
        fatalError("analytics needs an isolated evidence directory")
    }
    let directory = URL(fileURLWithPath: output).resolvingSymlinksInPath()
    precondition(directory.path.hasPrefix("/private/tmp/") || directory.path.hasPrefix("/tmp/"))
    let home = directory.deletingLastPathComponent().appendingPathComponent("analytics-state", isDirectory: true)
    func check(_ condition: @autoclosure () -> Bool, _ description: String) throws {
        guard condition() else { throw NSError(domain: description, code: 1) }
    }
    func safe() throws {
        try check(Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true, "expected background-only app")
        try check(app.activationPolicy() == .prohibited && !app.isActive && !NSRunningApplication.current.isActive, "activation is prohibited")
        try check(NSWorkspace.shared.frontmostApplication?.processIdentifier == frontmost, "desktop focus changed")
        try check(app.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow }, "visible window")
    }
    let db = home.appendingPathComponent("analytics.sqlite")
    func sqlite(_ sql: String) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/sqlite3")
        process.arguments = [db.path, sql]
        try process.run()
        process.waitUntilExit()
        try check(process.terminationStatus == 0, "sqlite fixture")
    }

    do {
        try safe()
        try manager.createDirectory(at: home, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? manager.removeItem(at: home) }
        let options = BindingOptions(homeDirectory: home.path, resourcesDirectory: Bundle.main.resourceURL!.path)
        try sqlite(AnalyticsFixture.v1)
        let first = try VeluneApplication.open(options: options)
        let legacy = try first.readObservedAnalytics(query: .request(requestId: "legacy-req-1/2"))
        guard case .request(let detail?) = legacy else { throw NSError(domain: "migrated request missing", code: 1) }
        try check(detail.request.value.attemptIndex == 2 && detail.request.payload == nil &&
                  detail.request.cost == nil && detail.linkedTurnId == nil && detail.prompt == nil, "v1 survived without fabricated prompt data")
        try first.shutdown()
        let entries = try manager.contentsOfDirectory(atPath: home.path)
        try check(entries.contains { $0.hasPrefix("before-analytics-v4-from-v1-") }, "private migration backup")
        try sqlite(AnalyticsFixture.v4)
        let core = try VeluneApplication.open(options: options)
        defer { try? core.shutdown() }

        var clock = AnalyticsFormat.date(AnalyticsFixture.now)
        var officialRefresh: [Bool] = []
        var trajectoryReads: [(TrajectoryExportOptions, (Result<TrajectoryExportResult, Error>) -> Void)] = []
        let originalReport = AnalyticsFixture.official(now: AnalyticsFixture.now)
        let store = AnalyticsStore(read: { query, done in
            done(Result { try core.readObservedAnalytics(query: query) })
        }, provider: { force, done in
            officialRefresh.append(force == .force)
            done(.success(originalReport))
        }, trajectory: { request, done in
            trajectoryReads.append((request.options, done))
        }, gatewayReport: { query, done in
            done(Result { try core.analyticsQuery(query: query) })
        }, executionReport: { query, done in
            done(Result { try core.executionAnalyticsQuery(query: query) })
        }, sessionComparison: { query, done in
            done(Result { try core.compareSessions(leftConversationId: query.leftID, rightConversationId: query.rightID,
                                                   fromMs: query.scope.fromMs, toMs: query.scope.toMs) })
        }, now: { clock })
        let owner = AnalyticsWindowController(store: store, onClose: {})
        let nav = owner.analyticsNavigation
        let window = owner.window!
        let view = nav.view
        var captures: [String] = []
        func buttons(in root: NSView) -> [NSButton] {
            (root as? NSButton).map { [$0] } ?? root.subviews.flatMap(buttons)
        }
        func press(_ title: String, in root: NSView) throws {
            guard let button = buttons(in: root).first(where: { $0.title == title && !$0.isHidden }) else {
                throw NSError(domain: "missing button \(title)", code: 1)
            }
            try check(button.isEnabled, "\(title) is enabled")
            button.performClick(nil)
        }
        func shot(_ name: String) throws {
            view.layoutSubtreeIfNeeded()
            guard capture else { return }
            for (suffix, size) in [("min", NSSize(width: 680, height: 460)), ("standard", NSSize(width: 860, height: 640))] {
                window.setContentSize(size)
                view.layoutSubtreeIfNeeded()
                try check(view.bounds.size == size, "\(name) did not fit \(size)")
                if let history = nav.current as? PromptHistoryController {
                    let table = history.table
                    try check(table.table.rect(ofColumn: 5).maxX <= table.scroll.contentSize.width + 1, "history change column fits")
                }
                if let usage = nav.current as? UsageViewController {
                    try check(usage.breakdown.content.scroll.bounds.height >= 83, "usage table shows at least two rows")
                }
                try safe()
                let appearances: [(String, NSAppearance.Name)] = [("", .aqua), ("-dark", .darkAqua)]
                for (variant, appearance) in appearances {
                    view.appearance = NSAppearance(named: appearance)
                    view.needsDisplay = true
                    view.displayIfNeeded()
                    guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
                        throw NSError(domain: "offscreen bitmap", code: 1)
                    }
                    view.cacheDisplay(in: view.bounds, to: bitmap)
                    let filename = "\(name)-\(suffix)\(variant).png"
                    try bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(filename))
                    captures.append(filename)
                }
            }
        }
        func key(_ code: UInt16, _ view: NSView) {
            let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                         windowNumber: window.windowNumber, context: nil, characters: "",
                                         charactersIgnoringModifiers: "", isARepeat: false, keyCode: code)!
            view.keyDown(with: event)
        }

        try check(nav.range == .week, "default range is seven days")
        nav.selectRange(.today)
        try check(nav.current?.scope.dayBoundariesMs.count == 2, "today uses one local-day bucket")
        nav.selectRange(.month)
        try check(nav.current?.scope.dayBoundariesMs.count == 31, "30 days use local-day boundaries")
        nav.selectRange(.week)
        let usage = nav.current as! UsageViewController
        try check(nav.range == .week && usage.breakdown.ranking.first?.totals.priced == 1, "usage coverage and initial scope")
        try check(usage.chart.points.flatMap(\.values).compactMap { $0 }.contains { $0 >= 1_000 },
                  "bar values match metered token counts")
        try check(usage.chart.accessibilityLabel()?.contains("输入 Token，输出 Token") == true, "chart series are discoverable")
        let routed = usage.breakdown.ranking.filter { $0.label == "gpt-5.5" }
        try check(routed.count == 2 && Set(routed.compactMap { usage.breakdown.origins[$0.key] }).count == 2,
                  "same model label shows distinct provider names")
        try shot("usage")
        try press(L10n.text("请求明细…"), in: usage.view)
        let ledger = nav.current as! RequestsTableController
        try check(ledger.rows.count == 7 && ledger.rows.first?.value.requestId == "latest-input", "ledger includes unassigned and failed requests")
        nav.pop()
        let grouping = usage.body.arrangedSubviews.compactMap { $0 as? NSSegmentedControl }.first!
        grouping.selectedSegment = 3
        _ = grouping.sendAction(grouping.action, to: grouping.target)
        let providers = usage.breakdown.ranking
        try check(providers.count == 2 && providers.first?.key == "prov-1" && providers.first?.totals.cacheReadTokens == 58_700 &&
                  providers.first?.totals.reasoningTokens == 70 && providers.first?.totals.cacheWriteTokens == nil, "provider totals preserve unknowns")
        usage.breakdown.content.table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        try press(L10n.text("请求明细…"), in: usage.view)
        try check((nav.current as? RequestsTableController)?.rows.map { $0.value.requestId } == ["retry-1/2"], "ledger respects provider selection")
        nav.pop()
        grouping.selectedSegment = 0
        _ = grouping.sendAction(grouping.action, to: grouping.target)
        let last = usage.chart.points.count - 1
        usage.chart.hover(at: NSPoint(x: usage.chart.x(last), y: usage.chart.plot.midY))
        try check(usage.chart.hoverIndex == last && usage.chart.accessibilityValue() != nil, "chart hover and accessible readout")
        let point = usage.chart.convert(NSPoint(x: usage.chart.x(last), y: usage.chart.plot.midY), to: nil)
        func mouse(_ type: NSEvent.EventType, at location: NSPoint, count: Int = 1) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: location, modifierFlags: [], timestamp: 0,
                               windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: count, pressure: 1)!
        }
        usage.chart.mouseDown(with: mouse(.leftMouseDown, at: point, count: 2))
        try check(nav.current === usage && usage.chart.pinnedIndex == nil, "press alone does not pin or drill")
        usage.chart.mouseUp(with: mouse(.leftMouseUp, at: .zero, count: 2))
        try check(nav.current === usage && usage.chart.pinnedIndex == nil, "release outside cancels the chart gesture")
        for _ in 0..<2 {
            usage.chart.mouseDown(with: mouse(.leftMouseDown, at: point))
            usage.chart.mouseUp(with: mouse(.leftMouseUp, at: point))
        }
        try check(nav.current === usage && usage.chart.pinnedIndex == last, "repeated single clicks keep the date pinned")
        let adjacent = usage.chart.convert(NSPoint(x: usage.chart.x(last - 1), y: usage.chart.plot.midY), to: nil)
        usage.chart.mouseDown(with: mouse(.leftMouseDown, at: adjacent, count: 2))
        usage.chart.mouseUp(with: mouse(.leftMouseUp, at: adjacent, count: 2))
        try check(nav.current === usage && usage.chart.pinnedIndex == last - 1, "two different dates cannot form a double click")
        key(124, usage.chart)
        key(123, usage.chart)
        try check(usage.chart.pinnedIndex == last - 1, "left arrow steps chart")
        try check(usage.chart.accessibilityPerformIncrement() && usage.chart.pinnedIndex == last, "accessible increment")
        key(36, usage.chart)
        try check(nav.current is ContextTopTable, "return opens chart day")
        nav.pop()
        try check(nav.current === usage && usage.chart.pinnedIndex == last && nav.range == .week, "back restores chart and range")
        usage.breakdown.content.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        try check(usage.chart.pinnedIndex == nil && usage.exportQuery?.scope.modelKey == usage.breakdown.ranking.first?.key,
                  "selecting a group replaces the pinned export day")
        usage.chart.pin(last)
        try check(usage.breakdown.content.table.selectedRow == -1 && usage.exportQuery?.scope.modelKey == nil &&
                  usage.exportQuery?.scope.fromMs == Int64(usage.chart.points[last].id), "pin replaces the selected export group")
        try press("显示每日数据", in: usage.view)
        guard let days = usage.body.arrangedSubviews.compactMap({ ($0 as? NSScrollView)?.documentView as? NSTableView })
            .first(where: { $0.accessibilityLabel() == L10n.text("每日用量数据") }) else {
            throw NSError(domain: "missing daily data", code: 1)
        }
        try check(days.selectedRow == last, "day table reveals the pinned date")
        days.selectRowIndexes(IndexSet(integer: last - 1), byExtendingSelection: false)
        try check(usage.chart.pinnedIndex == last - 1 && usage.exportQuery?.scope.fromMs == Int64(usage.chart.points[last - 1].id),
                  "day table changes the chart and the exported scope together")
        days.deselectAll(nil)
        try check(usage.chart.pinnedIndex == nil && usage.exportQuery?.scope.fromMs == usage.scope.fromMs,
                  "deselecting the daily row restores the full export range")
        try press("显示分组排行", in: usage.view)
        usage.openGroup(0)
        try check((nav.current as? ContextTopTable)?.rows.first?.conversationId == "conv-1", "usage group drills to sessions")
        nav.pop()

        let official = ProviderReportsController(store, scope: usage.scope)
        nav.push(official)
        try shot("official")
        let projected = ProviderReportProjection(report: originalReport, now: clock)
        try check(projected.organizations.count == 1 && projected.subscriptions.count == 1 &&
                  projected.organizations[0].rangeIsHeterogeneous, "official organization and subscription reports")
        clock = ProviderReportProjection.calendar.dateInterval(of: .month, for: clock)!.end
        official.load(force: false)
        try check(officialRefresh == [false, true] && ProviderReportProjection(report: originalReport, now: clock).organizations.isEmpty,
                  "UTC month turnover forces refresh and excludes previous org bill")
        try check(ProviderReportProjection(report: originalReport, now: clock).subscriptions.count == 1 &&
                  usage.breakdown.ranking.first?.totals.priced == 1, "subscriptions and local coverage remain independent")
        clock = AnalyticsFormat.date(AnalyticsFixture.now)
        nav.pop()

        nav.select(.quality)
        let quality = nav.current as! QualityViewController
        try press("每日输出速率…", in: quality.view)
        let rates = nav.current as! OutputRateController
        try check(rates.buckets.count == 7 && rates.buckets.contains {
            $0.totals.outputTokensPerSecond != nil && $0.totals.generationTokensPerSecond != nil &&
            $0.totals.outputTokensPerSecond != $0.totals.generationTokensPerSecond
        }, "daily effective and generation rates are distinct")
        guard let measured = rates.buckets.firstIndex(where: { $0.totals.outputTokensPerSecond != nil }) else {
            throw NSError(domain: "missing measured day", code: 1)
        }
        rates.chart.pin(measured)
        try shot("daily-output-rate")
        key(36, rates.chart)
        try check((nav.current as? RequestsTableController)?.query.scope.fromMs == rates.buckets[measured].fromMs,
                  "daily rate drills to requests in the selected day")
        nav.pop()
        nav.pop()
        try press("代理执行对比…", in: quality.view)
        guard let comparison = nav.current as? ExecutionComparisonController,
              let picker = comparison.body.arrangedSubviews.compactMap({ $0 as? NSStackView })
                .flatMap(\.arrangedSubviews).compactMap({ $0 as? NSPopUpButton }).first,
              let group = comparison.body.arrangedSubviews.compactMap({ ($0 as? NSScrollView)?.documentView as? NSTableView }).first else {
            throw NSError(domain: "missing execution comparison", code: 1)
        }
        for (index, title) in [(2, "reasoning-effort"), (3, "execution-location")] {
            picker.selectItem(at: index)
            _ = picker.sendAction(picker.action, to: picker.target)
            try check(group.numberOfRows > 0, "\(title) includes observed execution groups")
            group.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
            try shot(title)
            try press("查看轮次…", in: comparison.view)
            try check(nav.current is ExecutionGroupTurnsController, "\(title) drills into turns")
            nav.pop()
        }
        nav.pop()
        quality.ranking.content.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        try shot("quality")
        guard let route = quality.ranking.rows.first(where: { $0.providerId == "prov-1" }) else {
            throw NSError(domain: "missing quality route", code: 1)
        }
        try check(route.rateLimited == 1 && route.timeouts == 1 && route.generationP95 != nil, "quality outcomes and latency")
        var pendingQuality: [(Result<ObservedAnalyticsResult, Error>) -> Void] = []
        let deferredStore = AnalyticsStore(read: { _, done in pendingQuality.append(done) }, provider: store.provider, now: store.now)
        let filtered = QualityViewController(deferredStore, scope: quality.scope)
        _ = filtered.view
        pendingQuality.removeFirst()(.success(.quality(quality.ranking.rows)))
        filtered.ranking.content.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        guard let models = filtered.body.arrangedSubviews.compactMap({ $0 as? NSStackView })
            .flatMap(\.arrangedSubviews).compactMap({ $0 as? NSPopUpButton }).first, models.numberOfItems > 1 else {
            throw NSError(domain: "missing model filter", code: 1)
        }
        models.selectItem(at: 1)
        _ = models.sendAction(models.action, to: models.target)
        try check(filtered.exportQuery == nil && filtered.ranking.rows.isEmpty, "previous model cannot be exported during a filter change")
        filtered.refresh()
        pendingQuality.removeLast()(.failure(CocoaError(.fileReadUnknown)))
        pendingQuality.removeFirst()(.success(.quality(quality.ranking.rows)))
        try check(filtered.exportQuery == nil && filtered.ranking.rows.isEmpty && !filtered.status.stringValue.isEmpty,
                  "an older response cannot restore a previous selection over a failed filter")
        quality.open(route, issue: .rateLimited)
        let requests = nav.current as! RequestsTableController
        try check(requests.rows.map { $0.value.requestId } == ["retry-1"], "429 evidence exact filter")
        requests.table.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        requests.openRequest(0)
        let request = nav.current as! RequestDetailController
        try check(request.detail?.retryChain.map { $0.value.status } == [429, 200], "retry chain includes other route")
        try shot("request")
        request.openTurn()
        let turn = nav.current as! TurnDetailController
        try check(turn.detail?.activities.contains { $0.outputBytes == 12 && $0.event.referenceId == "tool-1" } == true &&
                  turn.detail?.requests.contains { $0.payload?.toolResultBytes == 780 } == true, "turn tool bytes and payload")
        try shot("turn")
        nav.pop()
        nav.pop()
        try check(nav.current === requests && requests.table.table.selectedRow == 0 && requests.query.sort == .latency, "back restores request selection and sort")
        guard let query = requests.exportQuery else { throw NSError(domain: "missing export scope", code: 1) }
        let export = ExportController(store, query: query, label: requests.exportScopeLabel)
        nav.push(export)
        guard let disclosure = nativeCheckViews(export.view).compactMap({ $0 as? DisclosureRow }).first else {
            throw NSError(domain: "missing export disclosure", code: 1)
        }
        let evidence = URL(fileURLWithPath: output, isDirectory: true)
        SettingsRedesignCheck.capture(window, to: evidence, as: "export-disclosure-collapsed")
        disclosure.setHoveredForCheck(true)
        SettingsRedesignCheck.capture(window, to: evidence, as: "export-disclosure-hover")
        disclosure.setHoveredForCheck(false)
        try check(window.makeFirstResponder(disclosure), "export disclosure can take keyboard focus")
        SettingsRedesignCheck.capture(window, to: evidence, as: "export-disclosure-focus")
        nativeCheckClick(disclosure)
        SettingsRedesignCheck.capture(window, to: evidence, as: "export-disclosure-expanded")
        let exported = try JSONSerialization.jsonObject(with: Data((export.json ?? "").utf8)) as? [String: Any]
        let exportedRows = exported?["rows"] as? [[String: Any]]
        try check(exported?["included"] as? Int == 1 && exportedRows?.first?["status"] as? Int == 429,
                  "export follows filtered selection")
        try shot("export")
        nav.pop()
        nav.pop()

        nav.select(.context)
        let context = nav.current as! ContextTopTable
        var previewedConversation: String?
        context.analytics.previewConversation = { id, _ in previewedConversation = id }
        let ranking = context.ranking.table
        ranking.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        ranking.keyDown(with: listCheckKey(ranking.window!, code: 49, text: " "))
        try check(previewedConversation == context.rows.first?.conversationId && previewedConversation != nil,
                  "Space in the ranking previews the selected conversation")

        try check(context.rows.first?.peakTurnId == "later-205", "peak after 200 turns")
        try shot("context")
        try press("Harness 对比…", in: context.view)
        let harnesses = nav.current as! HarnessComparisonController
        let profiles = harnesses.profiles
        try check(profiles.count == 2 && profiles[0].gateway.requestCount == 5 &&
                  profiles[0].requestInput.peak == 36_000 && profiles[0].requestInput.changeP50 == -10_000 &&
                  profiles[0].payloadSamples == 3 && profiles[0].payload.toolResultBytes == 2_840,
                  "Harness comparison separates attempts, input changes and measured payload")
        try check(profiles[1].gateway.requestCount == 0 && profiles[1].turnContext.typical == 60_000 &&
                  profiles[1].turnCacheRatio == 0.75, "native-only context stays distinct")
        let prompts = profiles[0].prompts!
        try check(prompts.calls == 4 && prompts.errors == 0 && prompts.requests == 3 &&
                  prompts.score?.total == 80 && prompts.score?.cache == 35 && prompts.score?.pace == 0 &&
                  prompts.baseline == 3500 && prompts.growth == 34_800 && prompts.mcp == 1000 &&
                  prompts.parts.count == 7 && prompts.tags.contains("file-reader") && profiles[1].prompts == nil,
                  "score counts successful retry once and preserves separate native evidence")
        try shot("harness-comparison")
        try press(L10n.text("最近提示词…"), in: harnesses.view)
        try check(nav.current is PromptDetailController, "latest prompt opens without traversing the ledger")
        nav.pop()
        try press(L10n.text("请求轨迹…"), in: harnesses.view)
        let history = nav.current as! PromptHistoryController
        try check(history.chart.points.count == 3 && history.table.table.selectedRow == 2, "latest request pinned")
        history.chart.pin(1)
        history.refresh()
        try check(history.chart.pinnedIndex == 1 && history.table.table.selectedRow == 1, "refresh retains pinned request")
        try shot("prompt-history")
        key(36, history.chart)
        let past = nav.current as! RequestDetailController
        try check(past.requestID == "peak-input" && past.detail?.prompt?.tokens == 36_000, "history opens exact request")
        try press(L10n.text("提示词构成…"), in: past.view)
        try check((nav.current as? PromptDetailController)?.items.table.numberOfRows == 8, "prompt detail covers all categories")
        try shot("prompt-breakdown")
        nav.pop()
        nav.pop()
        try check(nav.current === history && history.chart.pinnedIndex == 1, "back restores selected request")
        nav.pop()
        for (title, id) in [("峰值请求…", "peak-input"), ("最新请求…", "latest-input")] {
            try press(title, in: harnesses.view)
            try check((nav.current as? RequestDetailController)?.detail?.request.value.requestId == id, "exact Harness request")
            nav.pop()
        }
        try press("峰值轮次…", in: harnesses.view)
        try check((nav.current as? TurnDetailController)?.turnID == "later-205", "full-range peak context")
        nav.pop()
        try press("会话…", in: harnesses.view)
        try check((nav.current as? ContextTopTable)?.rows.map(\.conversationId) == ["conv-1"], "sessions scoped to Harness")
        nav.pop()
        nav.pop()
        try check(nav.current === context && nav.range == .week, "back restores context and period")
        context.ranking.table.selectRowIndexes(IndexSet([0, 1]), byExtendingSelection: false)
        context.openComparison()
        try check(nav.current is SessionComparisonController, "two selected sessions side by side")
        try shot("comparison")
        let compared = nav.current!
        let charts = compared.children.compactMap { ($0 as? SessionDetailController)?.chart }
        try check(charts.count == 2 && charts[0].sharedSlotCount == 206 && charts[1].sharedSlotCount == 206 &&
                  charts[0].sharedMaximum == charts[1].sharedMaximum, "comparison aligns turn and occupancy scales")
        try press("对比指标…", in: compared.view)
        let comparisonMetrics = nav.current as! SessionComparisonMetricsController
        try check(comparisonMetrics.body.arrangedSubviews.compactMap { ($0 as? NSScrollView)?.documentView as? NSTableView }
            .first?.numberOfRows == 15, "comparison retains baseline execution and usage metrics")
        try shot("comparison-metrics")
        nav.pop()
        nav.pop()
        try check(context.ranking.table.selectedRowIndexes.count == 2, "back restores multiple selection")
        context.ranking.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        try press("会话详情…", in: context.view)
        let session = nav.current as! SessionDetailController
        try check(session.chart.points.count == 206 && session.chart.points.last?.id == "later-205" &&
                  session.chart.points.contains { $0.values == [nil] }, "full session with missing samples")
        try shot("session")
        try press("导出会话轨迹…", in: session.view)
        let trajectory = nav.current as! ExportController
        try check(trajectoryReads.count == 1 && !trajectoryReads[0].0.includeReasoning && trajectoryReads[0].0.redactPaths,
                  "trajectory preserves default export options")
        trajectoryReads[0].1(.failure(CocoaError(.fileReadUnknown)))
        try shot("trajectory-error")
        try press("重试", in: trajectory.view)
        try press("包含推理", in: trajectory.view)
        try press("脱敏本地路径", in: trajectory.view)
        try check(trajectoryReads.count == 4 && trajectoryReads[3].0.includeReasoning && !trajectoryReads[3].0.redactPaths,
                  "retry and both toggles regenerate the trajectory")
        let result = TrajectoryExportResult(schemaVersion: "trajectory-test", source: "合成会话", json: "{\"current\":true}",
                                            recordCount: 3, approxTokens: 42, truncated: false, diagnostics: ["合成诊断"])
        trajectoryReads[3].1(.success(result))
        trajectoryReads[1].1(.failure(CocoaError(.fileReadUnknown)))
        try check(trajectory.json == result.json && trajectory.body.arrangedSubviews.compactMap { $0 as? NSTextField }.contains {
            !$0.isHidden && $0.stringValue.contains("合成会话") && $0.stringValue.contains("42 Token")
        }, "latest export carries format, origin and size even after an older reply")
        try press("JSON 预览", in: trajectory.view)
        try shot("trajectory")
        let saved = directory.appendingPathComponent("conversation-trajectory.json")
        try ExportController.writeJSON(trajectory.json!, to: saved)
        let savedJSON = try String(contentsOf: saved, encoding: .utf8)
        try check(savedJSON == result.json, "saved file uses the regenerated JSON")
        nav.pop()
        session.turns.table.scrollRowToVisible(205)
        let offset = session.turns.scroll.contentView.bounds.origin.y
        try check(offset > 0, "session detail scrolls")
        session.chart.pin(205)
        key(36, session.chart)
        try check((nav.current as? TurnDetailController)?.turnID == "later-205", "peak drills to exact turn")
        nav.pop()
        view.layoutSubtreeIfNeeded()
        try check(session.chart.pinnedIndex == 205 && abs(session.turns.scroll.contentView.bounds.origin.y - offset) < 1,
                  "back restores peak pin and scroll")
        try safe()
        try JSONSerialization.data(withJSONObject: ["passed": true, "captures": captures,
                                                     "activationPolicy": "prohibited", "visibleWindows": 0],
                                   options: [.prettyPrinted, .sortedKeys])
            .write(to: directory.appendingPathComponent("provider-analytics-check.json"))
    } catch {
        FileHandle.standardError.write(Data("FAIL analytics: \(error)\n".utf8))
        exit(1)
    }
    print("PASS native analytics: migration, three pillars, full session, retry drill-down, export, UTC turnover, chart and back state")
    exit(0)
}
#endif
