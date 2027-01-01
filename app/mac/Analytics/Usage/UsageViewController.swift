import AppKit
import VeluneBindings

@MainActor
final class UsageViewController: AnalyticsPage {
    override var pageTitle: String { L10n.text("用量") }
    override var exportQuery: EvidenceQuery? {
        guard loadedSource == source, loadedGrouping == grouping else { return nil }
        var filter = EvidenceFilter.all
        filter.source = source
        return EvidenceQuery(scope: selection?.scope ?? scope, kind: source == .gateway ? .request : .turn,
                             filter: filter, sort: .inputTokens)
    }

    override var exportScopeLabel: String {
        let name = source == .gateway ? L10n.text("网关") : "Harness"
        return selection.map { "\($0.label) / \(name)" } ?? name
    }

    private var selection: (scope: ObservedScope, label: String)? {
        if !breakdown.content.scroll.isHidden, let selected = groupScope(breakdown.content.table.selectedRow) {
            return selected
        }
        if let pinned = chart.pinnedIndex, buckets.indices.contains(pinned) {
            let day = buckets[pinned]
            return (scope.day(day), AnalyticsFormat.day(day.fromMs))
        }
        return nil
    }

    let chart = BarChartView(label: L10n.text("每日观测 Token"))
    let breakdown = UsageBreakdownTable()
    private var source: ObservedSource = .gateway
    private var grouping: UsageGrouping = .model
    private var loadedSource: ObservedSource?
    private var loadedGrouping: UsageGrouping?
    private let routeRead = LatestAnalyticsRead()
    private var buckets: [UsageBucket] = []
    private let summary = AnalyticsPage.label("")
    private let readout = AnalyticsPage.label("")
    private lazy var data = Self.button(L10n.text("显示每日数据")) { [weak self] in self?.toggleDays() }
    private lazy var ledger = Self.button(L10n.text("请求明细…")) { [weak self] in
        guard let self, var query = exportQuery else { return }
        query.sort = .recent
        push(RequestsTableController(analytics, query: query, label: exportScopeLabel))
    }
    private lazy var group = NSSegmentedControl(labels: [L10n.text("模型"), L10n.text("项目"), L10n.text("代理"), L10n.text("提供商")], trackingMode: .selectOne,
                                                target: self, action: #selector(changeGrouping(_:)))
    private let dayTable = AnalyticsTable([.init(L10n.text("日期"), 120), .init(L10n.text("输入 Token"), 112, numeric: true),
                                           .init(L10n.text("输出 Token"), 112, numeric: true), .init(L10n.text("计量覆盖"), 90, numeric: true),
                                           .init(L10n.text("缓存读"), 80, numeric: true), .init(L10n.text("缓存写"), 80, numeric: true),
                                           .init(L10n.text("推理"), 80, numeric: true), .init(L10n.text("估算费用"), 100, numeric: true)], label: L10n.text("每日用量数据"))

    override func viewDidLoad() {
        super.viewDidLoad()
        body.spacing = 7
        let title = ToolUI.heading(pageTitle)
        title.font = .systemFont(ofSize: 18, weight: .semibold)
        let period = Self.label(L10n.text("Velune 本地观测   {0} 至 {1}", AnalyticsFormat.day(scope.fromMs), AnalyticsFormat.day(scope.toMs - 1)))
        add(Self.row([title, period]), fill: false)
        let sources = NSSegmentedControl(labels: [L10n.text("网关"), "Harness"], trackingMode: .selectOne,
                                         target: self, action: #selector(changeSource(_:)))
        sources.selectedSegment = 0
        sources.setAccessibilityLabel(L10n.text("观测来源"))
        let official = Self.button(L10n.text("官方账单与订阅用量")) { [weak self] in
            guard let self else { return }
            push(ProviderReportsController(analytics, scope: scope))
        }
        add(Self.row([sources, ledger, official]), fill: false)
        add(summary)
        add(chart)
        chart.heightAnchor.constraint(greaterThanOrEqualToConstant: 92).isActive = true
        let chartHeight = chart.heightAnchor.constraint(equalToConstant: 128)
        chartHeight.priority = .defaultLow
        chartHeight.isActive = true
        for table in [dayTable, breakdown.content] {
            let readable = table.scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 100)
            readable.priority = .defaultHigh
            readable.isActive = true
        }
        add(chart.legend([L10n.text("输入 Token"), L10n.text("输出 Token")]), fill: false)
        chart.onReadout = { [weak self] in self?.readout.stringValue = $0 }
        chart.onPin = { [weak self] index in
            guard let self else { return }
            breakdown.content.table.deselectAll(nil)
            let table = dayTable.table
            if table.selectedRow != index {
                table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
                if !dayTable.scroll.isHidden { table.scrollRowToVisible(index) }
            }
            updateActions()
        }
        chart.onDrill = { [weak self] in self?.openDay($0.id) }
        group.selectedSegment = 0
        group.setAccessibilityLabel(L10n.text("用量分组"))
        add(Self.row([readout, data]))
        add(group, fill: false)
        add(breakdown.content.scroll)
        add(dayTable.scroll)
        dayTable.scroll.isHidden = true
        add(status)
        status.isHidden = true
        dayTable.open = { [weak self] index in
            guard let self, buckets.indices.contains(index) else { return }
            openDay(String(buckets[index].fromMs))
        }
        breakdown.content.open = { [weak self] in self?.openGroup($0) }
        dayTable.selectionChanged = { [weak self] in
            guard let self, !dayTable.scroll.isHidden else { return }
            let row = dayTable.table.selectedRow
            if row < 0 {
                chart.clearPin()
                updateActions()
            } else if row != chart.pinnedIndex {
                chart.pin(row)
            }
        }
        breakdown.content.selectionChanged = { [weak self] in
            guard let self else { return }
            if breakdown.content.table.selectedRow >= 0 {
                chart.clearPin()
                dayTable.table.deselectAll(nil)
            }
            updateActions()
        }
        refresh()
    }

    private func toggleDays() {
        dayTable.scroll.isHidden.toggle()
        let showsDays = !dayTable.scroll.isHidden
        group.isHidden = showsDays
        breakdown.content.scroll.isHidden = showsDays
        data.title = showsDays ? L10n.text("显示分组排行") : L10n.text("显示每日数据")
        if showsDays, let index = chart.pinnedIndex { dayTable.table.scrollRowToVisible(index) }
        updateActions()
    }

    @objc private func changeSource(_ sender: NSSegmentedControl) {
        let next: ObservedSource = sender.selectedSegment == 0 ? .gateway : .harness
        guard next != source else { return }
        source = next
        if next == .harness && grouping == .provider {
            grouping = .model
            group.selectedSegment = 0
        }
        group.setEnabled(next == .gateway, forSegment: 3)
        group.setToolTip(next == .gateway ? nil : L10n.text("Harness 轮次不一定经过网关，无法按提供商归属"), forSegment: 3)
        ledger.isHidden = next != .gateway
        refresh()
    }
    @objc private func changeGrouping(_ sender: NSSegmentedControl) {
        guard (0..<4).contains(sender.selectedSegment) else { return }
        let next: UsageGrouping = [.model, .project, .agent, .provider][sender.selectedSegment]
        guard next != grouping else { return }
        grouping = next
        refresh()
    }
    override func refresh() {
        routeRead.invalidate()
        status.isHidden = false
        ledger.isEnabled = false
        if source != loadedSource {
            loadedSource = nil
            summary.stringValue = ""
            buckets = []
            chart.setPoints([])
            dayTable.update([])
        }
        if source != loadedSource || grouping != loadedGrouping {
            loadedGrouping = nil
            breakdown.update([], source: source, modelGrouping: grouping == .model)
        }
        updateActions()
        read(.usage(scope: scope, source: source, grouping: grouping)) { [weak self] result in
            guard let self, case .usage(let value) = result else { return }
            loadedSource = source
            loadedGrouping = grouping
            ledger.isEnabled = true
            let totals = value.totals
            summary.stringValue = L10n.text("输入 {0}    输出 {1}    完整计量 {2}", AnalyticsFormat.tokens(totals.inputTokens), AnalyticsFormat.tokens(totals.outputTokens), UsageBreakdownTable.coverage(totals))
            if source == .gateway {
                summary.stringValue += L10n.text("    估算 {0}（{1}）", AnalyticsFormat.costs(totals.costs), UsageBreakdownTable.costCoverage(totals))
            }
            let extra = [L10n.text("缓存读") + " " + AnalyticsFormat.tokens(totals.cacheReadTokens),
                         L10n.text("缓存写") + " " + AnalyticsFormat.tokens(totals.cacheWriteTokens),
                         L10n.text("推理") + " " + AnalyticsFormat.tokens(totals.reasoningTokens), L10n.text("仅合计已上报项")]
            summary.stringValue += "\n" + extra.joined(separator: "    ")
            buckets = value.days
            chart.setPoints(value.days.map { day in
                let input = day.totals.inputTokens
                let output = day.totals.outputTokens
                return AnalyticsChartPoint(id: String(day.fromMs), label: AnalyticsFormat.day(day.fromMs),
                                           values: [input.map { Double($0) }, output.map { Double($0) }],
                                           detail: L10n.text("输入 {0}，输出 {1}", AnalyticsFormat.tokens(input), AnalyticsFormat.tokens(output)))
            })
            breakdown.update(value.ranking, source: source, modelGrouping: grouping == .model)
            if source == .gateway, grouping == .model, !value.ranking.isEmpty {
                routeRead.load(.quality(scope: scope, providerModelId: nil), using: analytics.read) { [weak self] result in
                    guard let self, case .success(.quality(let routes)) = result else { return }
                    breakdown.update(value.ranking, source: .gateway, modelGrouping: true, routes: routes)
                    updateActions()
                }
            }
            dayTable.update(value.days.map {
                [AnalyticsFormat.day($0.fromMs), AnalyticsFormat.tokens($0.totals.inputTokens),
                 AnalyticsFormat.tokens($0.totals.outputTokens), UsageBreakdownTable.coverage($0.totals),
                 AnalyticsFormat.tokens($0.totals.cacheReadTokens), AnalyticsFormat.tokens($0.totals.cacheWriteTokens),
                 AnalyticsFormat.tokens($0.totals.reasoningTokens), AnalyticsFormat.costs($0.totals.costs)]
            }, ids: value.days.map { String($0.fromMs) })
            status.isHidden = true
            updateActions()
        }
    }

    func openDay(_ id: String) {
        guard loadedSource == source, let day = buckets.first(where: { String($0.fromMs) == id }) else { return }
        open(scope.day(day), label: AnalyticsFormat.day(day.fromMs))
    }

    func openGroup(_ index: Int) {
        guard loadedSource == source, loadedGrouping == grouping, let selected = groupScope(index) else { return }
        open(selected.scope, label: selected.label)
    }

    private func groupScope(_ index: Int) -> (scope: ObservedScope, label: String)? {
        guard breakdown.ranking.indices.contains(index) else { return nil }
        let row = breakdown.ranking[index]
        var selected = scope
        switch grouping {
        case .model: selected.modelKey = row.key
        case .project: selected.projectId = row.key
        case .agent: selected.runtimeId = row.key
        case .provider: selected.providerId = row.key
        }
        let label = breakdown.origins[row.key].map { "\(row.displayLabel) / \($0)" } ?? row.displayLabel
        return (selected, label)
    }

    private func open(_ scope: ObservedScope, label: String) {
        var filter = EvidenceFilter.all
        filter.source = source
        push(ContextTopTable(analytics, scope: scope, filter: filter, title: label, initialSort: .totalTokens))
    }
}
