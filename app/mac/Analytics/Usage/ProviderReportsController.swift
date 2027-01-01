import AppKit
import VeluneBindings

@MainActor
final class ProviderReportsController: AnalyticsPage {
    override var pageTitle: String { L10n.text("官方账单与订阅用量") }
    private let monthLabel = AnalyticsPage.label("")
    private let organizations = AnalyticsTable([.init(L10n.text("范围"), 110), .init(L10n.text("官方费用"), 105, numeric: true),
                                                .init(L10n.text("截止时间"), 304), .init(L10n.text("费用覆盖"), 69, numeric: true)], label: L10n.text("UTC 本月组织费用"))
    private let sources = AnalyticsTable([.init(L10n.text("来源"), 108), .init(L10n.text("原周期与截止"), 208), .init(L10n.text("报告用量与单位"), 188)],
                                         label: L10n.text("官方订阅用量和报告状态"))
    private var scheduled: Task<Void, Never>?
    private var report: ProviderAnalyticsReport?
    private var displayedSources: [ProviderAnalyticsSource] = []
    private var month: Int64?
    private var retryCount = 0

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle)
        add(monthLabel)
        add(organizations.scroll)
        add(Self.label(L10n.text("订阅用量沿用各提供商的周期、单位与截止时间"), secondary: false))
        add(sources.scroll)
        organizations.scroll.heightAnchor.constraint(equalTo: sources.scroll.heightAnchor).isActive = true
        add(status)
        sources.open = { [weak self] index in self?.openSource(index) }
        load(force: false)
    }

    override func refresh() {
        retryCount = 0
        load(force: true)
    }

    override func didReturn() {
        if month != ProviderReportProjection.monthStart(analytics.now()) { refresh() }
    }

    func load(force: Bool) {
        scheduled?.cancel()
        let now = analytics.now()
        let current = ProviderReportProjection.monthStart(now)
        let crossed = month.map { $0 != current } ?? false
        month = current
        monthLabel.stringValue = L10n.text("UTC 本月组织费用  /  {value}", ProviderReportFormatting.utcTimestamp(current))
        if let report { show(report, now: now) }
        status.stringValue = L10n.text("正在读取官方报告…")
        pageRead.load(force || crossed ? .force : .ifNeeded, using: analytics.provider) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error):
                status.stringValue = L10n.diagnostic(error.localizedDescription)
            case .success(let report):
                self.report = report
                let readAt = analytics.now()
                if ProviderReportProjection.monthStart(readAt) != current {
                    load(force: false)
                    return
                }
                show(report, now: readAt)
                let refreshing = report.sources.contains(where: { $0.refreshing })
                status.stringValue = refreshing ? L10n.text("提供商正在更新报告…") : ""
                if refreshing { retryCount += 1 }
            }
            scheduleNextRead()
        }
    }

    private func scheduleNextRead() {
        let now = analytics.now()
        let end = ProviderReportProjection.calendar.dateInterval(of: .month, for: now)!.end
        let checking = report?.sources.contains(where: { $0.refreshing }) == true && retryCount < 20
        let delay = checking ? 1.0 : max(0.2, end.timeIntervalSince(now) + 0.2)
        scheduled = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(delay)) } catch { return }
            self?.load(force: false)
        }
    }

    private func show(_ report: ProviderAnalyticsReport, now: Date) {
        let snapshot = ProviderReportProjection(report: report, now: now)
        let rows = snapshot.organizations.map { total in
            let costs = total.costs.map { ProviderReportFormatting.money($0.amount, $0.currency) }.joined(separator: " / ")
            let cutoff = total.rangeEndAtMs.map(ProviderReportFormatting.utcTimestamp)
                ?? ProviderReportFormatting.utcRange(total.rangeEndMinAtMs, total.rangeEndMaxAtMs)
            return [ProviderReportFormatting.scope(total.scope, id: nil), costs.isEmpty ? L10n.text("未报告") : costs,
                    cutoff, "\(total.costSourceCount)/\(total.sourceCount)"]
        }
        organizations.update(rows.isEmpty ? [[L10n.text("暂无本月报告"), "—", "—", "—"]] : rows)
        displayedSources = snapshot.subscriptions + report.sources.filter { $0.kind != .chatgptSubscription }
        sources.update(displayedSources.map { source in
            let subscription = source.kind == .chatgptSubscription
            let state = ProviderReportFormatting.analyticsState(source.state, kind: source.kind)
            return [L10n.diagnostic(source.label), subscription ? ProviderReportProjection.period(source) : L10n.text("组织报告来源"),
                    subscription && source.state == .available ? ProviderReportProjection.subscriptionMeasures(source) : state]
        }, ids: displayedSources.map(\.id))
    }

    private func openSource(_ index: Int) {
        guard displayedSources.indices.contains(index) else { return }
        push(ProviderSourceController(analytics, scope: scope, source: displayedSources[index]))
    }
}

@MainActor
private final class ProviderSourceController: AnalyticsPage {
    let source: ProviderAnalyticsSource
    override var pageTitle: String { L10n.diagnostic(source.label) }
    init(_ analytics: AnalyticsStore, scope: ObservedScope, source: ProviderAnalyticsSource) {
        self.source = source
        super.init(analytics, scope: scope)
    }
    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: ProviderReportFormatting.sourceKind(source.kind))
        let table = AnalyticsTable([.init(L10n.text("项目"), 160), .init(L10n.text("官方报告"), 290)], label: L10n.text("官方报告详情"))
        var rows = [
            [L10n.text("状态"), ProviderReportFormatting.analyticsState(source.state, kind: source.kind)],
            [L10n.text("周期"), ProviderReportProjection.period(source)],
            [L10n.text("范围"), ProviderReportFormatting.scope(source.scope, id: source.scopeId ?? source.organizationId)],
        ]
        if let cutoff = source.dataRefreshedAtMs { rows.append([L10n.text("官方更新"), ProviderReportFormatting.utcTimestamp(cutoff)]) }
        if source.kind == .chatgptSubscription {
            rows.append([L10n.text("账户用量"), ProviderReportProjection.subscriptionMeasures(source)])
            rows += (source.profile?.daily ?? []).map { [$0.date, "\(AnalyticsFormat.tokens($0.tokens)) Token"] }
            if let balance = source.credits?.balance { rows.append([L10n.text("Credits 余额"), balance]) }
            if let observed = source.creditsObservedAtMs {
                rows.append([L10n.text("余额读取"), ProviderReportFormatting.utcTimestamp(observed)])
            }
            if let resets = source.bankedResets {
                rows.append([L10n.text("可用重置权益"), resets.availableCount.map(String.init) ?? L10n.text("未报告")])
                rows += (resets.grants ?? []).map { [$0.title ?? $0.resetType, $0.expiresAt.map { L10n.text("到期 {value}", $0) } ?? $0.status] }
            }
        } else {
            rows += (source.costs ?? []).map { [L10n.text("费用"), ProviderReportFormatting.money($0.amount, $0.currency)] }
        }
        rows += source.failures.map { [ProviderReportFormatting.analyticsArea($0.area), L10n.diagnostic($0.message)] }
        rows += (source.modelUsage ?? []).map { row in
            var metrics = [row.date, row.inputTokens.map { L10n.text("输入 {value} Token", $0) }, row.outputTokens.map { L10n.text("输出 {value} Token", $0) },
                           row.requests.map { L10n.text("{value} 请求", $0) }, row.turns.map { L10n.text("{value} 轮次", $0) },
                           row.credits.map { "\($0) Credits" }, row.relativeUsage.map { L10n.text("相对用量 {value}", $0) }]
            if let from = row.fromMs, let to = row.toMs { metrics.append(ProviderReportFormatting.utcRange(from, to)) }
            return [row.model, metrics.compactMap { $0 }.joined(separator: L10n.text("，"))]
        }
        details = table
        add(table.scroll)
        table.update(rows)
    }
    private var details: AnalyticsTable?
}
