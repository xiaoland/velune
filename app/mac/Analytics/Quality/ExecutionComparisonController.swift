import AppKit
import VeluneBindings

@MainActor
final class ExecutionComparisonController: AnalyticsPage {
    private enum Dimension: Int {
        case agent, model, effort, location, context
        static let titles = [L10n.text("代理"), L10n.text("模型与来源"), L10n.text("推理强度"), L10n.text("执行位置"), L10n.text("上下文压力区")]
    }

    override var pageTitle: String { L10n.text("代理执行对比") }
    private var dimension = Dimension.agent
    private var report: ExecutionAnalyticsReport?
    private var groups: [ExecutionComparisonGroup] = []
    private let summary = AnalyticsPage.label("")
    private let phases = AnalyticsPage.label("")
    private let table = AnalyticsTable([
        .init(L10n.text("分组"), 136), .init(L10n.text("轮次 / 完成率"), 109, numeric: true),
        .init(L10n.text("耗时 P50 / P95"), 116, numeric: true), .init(L10n.text("工具 / 压缩 / 重试"), 132, numeric: true),
        .init(L10n.text("网关输入 / 输出"), 126, numeric: true), .init(L10n.text("代理输入 / 输出"), 126, numeric: true),
    ], label: L10n.text("代理执行对比"))
    private lazy var details = Self.button(L10n.text("查看轮次…")) { [weak self] in
        guard let self else { return }
        open(table.table.selectedRow)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: L10n.text("完成率按运行终态统计。"))
        let picker = ToolPicker(Dimension.titles, selected: 0) { [weak self] index in
            guard let self, let next = Dimension(rawValue: index) else { return }
            dimension = next
            table.table.deselectAll(nil)
            render()
        }
        picker.setAccessibilityLabel(L10n.text("执行对比维度"))
        add(Self.row([picker, details]), fill: false)
        add(summary)
        add(phases)
        add(table.scroll)
        add(status)
        table.open = { [weak self] in self?.open($0) }
        table.selectionChanged = { [weak self] in self?.updateDetails() }
        updateDetails()
        refresh()
    }

    override func refresh() {
        status.stringValue = L10n.text("正在读取…")
        pageRead.load(scope.executionQuery(), using: analytics.executionReport) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error): status.stringValue = L10n.diagnostic(error.localizedDescription)
            case .success(let report):
                self.report = report
                render()
            }
        }
    }

    private func render() {
        guard let report else { return }
        let total = report.overview
        summary.stringValue = L10n.text("{0} 轮，{1} 完成，{2} 失败，{3} 取消，{4} 未知", total.turnCount, total.completedCount, total.failedCount, total.cancelledCount, total.unknownCount)
        phases.stringValue = L10n.text("累计 {0}，网关模型 {1}，等待人工 {2}，工具 {3}，未归因 {4}", AnalyticsFormat.ms(total.totalWallMs), AnalyticsFormat.ms(total.totalGatewayModelMs), AnalyticsFormat.ms(total.totalHumanWaitMs), AnalyticsFormat.ms(total.totalObservedToolMs), AnalyticsFormat.ms(total.totalUnattributedMs))
        groups = switch dimension {
        case .agent: report.byRuntime
        case .model: report.byModel
        case .effort: report.byEffort
        case .location: report.byLocation
        case .context: []
        }
        if dimension == .context {
            let zones = report.byContextZone
            phases.stringValue = L10n.text("缓存冷重载 {0} 次，未命中 {1} Token", report.cacheColdReloadCount, AnalyticsFormat.tokens(report.cacheColdReloadUncachedTokens))
            table.update(zones.map { row(Self.contextName($0.contextZone), $0.totals) })
        } else {
            table.update(groups.map { group in
                let subtitle = dimension == .model ? group.subtitle.map { L10n.text($0) } : group.subtitle
                return row([groupName(group), subtitle].compactMap { $0 }.joined(separator: " / "), group.totals)
            }, ids: groups.map(\.key))
        }
        status.stringValue = report.storageWarning.map(L10n.diagnostic) ?? (total.turnCount == 0 ? L10n.text("该范围内没有代理执行记录。") : "")
        updateDetails()
    }

    private func groupName(_ group: ExecutionComparisonGroup) -> String {
        switch dimension {
        case .model: group.modelLabel ?? L10n.text("未指定")
        case .effort: group.effort ?? L10n.text("未指定")
        case .location: group.executionLocation.map(AnalyticsFormat.executionLocation) ?? group.name
        case .agent, .context: group.name
        }
    }

    private func updateDetails() {
        details.isHidden = dimension == .context
        details.isEnabled = groups.indices.contains(table.table.selectedRow)
    }

    private func row(_ name: String, _ total: ExecutionAnalyticsTotals) -> [String] {
        [name, "\(total.turnCount) / \(AnalyticsFormat.ratio(total.completionRate))",
         "\(AnalyticsFormat.ms(total.wallP50Ms)) / \(AnalyticsFormat.ms(total.wallP95Ms))",
         "\(total.toolCallCount) / \(total.compactionCount) / \(total.runtimeRetryCount)",
         "\(AnalyticsFormat.tokens(total.gatewayInputTokens)) / \(AnalyticsFormat.tokens(total.gatewayOutputTokens))",
         "\(AnalyticsFormat.tokens(total.harnessInputTokens)) / \(AnalyticsFormat.tokens(total.harnessOutputTokens))"]
    }

    private static func contextName(_ zone: AnalyticsContextZone) -> String {
        switch zone {
        case .smart: L10n.text("充裕区 <40%")
        case .caution: L10n.text("预警区 40–<50%")
        case .high: L10n.text("高压区 ≥50%")
        case .unknown: L10n.text("未知")
        }
    }

    private func open(_ index: Int) {
        guard groups.indices.contains(index) else { return }
        let group = groups[index]
        var query = scope.executionQuery()
        query.runtimeId = group.runtimeId
        query.modelSource = group.modelSource
        if dimension == .model { query.modelLabel = group.modelLabel ?? "" }
        if dimension == .effort { query.effort = group.effort ?? "" }
        query.executionLocation = group.executionLocation
        push(ExecutionGroupTurnsController(analytics, scope: scope, query: query, label: groupName(group)))
    }
}

private extension ObservedScope {
    func executionQuery() -> ExecutionAnalyticsQuery {
        ExecutionAnalyticsQuery(fromMs: fromMs, toMs: toMs, runtimeId: nil, modelSource: nil, modelLabel: nil,
                                effort: nil, executionLocation: nil, outcome: nil, turnLimit: 1)
    }
}
