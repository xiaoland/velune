import AppKit
import VeluneBindings

@MainActor
final class SessionComparisonController: AnalyticsPage {
    private let left: SessionDetailController
    private let right: SessionDetailController
    private let filter: EvidenceFilter
    override var pageTitle: String { L10n.text("并排比较会话") }

    init(_ analytics: AnalyticsStore, scope: ObservedScope, filter: EvidenceFilter, left: ObservedSessionRank, right: ObservedSessionRank) {
        self.left = SessionDetailController(analytics, scope: scope, filter: filter, session: left, compact: true)
        self.right = SessionDetailController(analytics, scope: scope, filter: filter, session: right, compact: true)
        self.filter = filter
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        for page in [left, right] {
            page.navigation = navigation
            page.chartUpdated = { [weak self] in self?.alignCharts() }
            addChild(page)
        }
        if filter == .all && scope.projectId == nil && scope.runtimeId == nil && scope.providerId == nil && scope.modelKey == nil {
            add(Self.button(L10n.text("对比指标…")) { [weak self] in
                guard let self else { return }
                push(SessionComparisonMetricsController(analytics, scope: scope, left: left.rank, right: right.rank))
            }, fill: false)
        }
        let pair = Self.row([left.view, right.view])
        pair.alignment = .top
        pair.distribution = .fillEqually
        pair.spacing = 0
        for child in pair.arrangedSubviews { child.heightAnchor.constraint(equalTo: pair.heightAnchor).isActive = true }
        add(pair)
        left.chart.topAnchor.constraint(equalTo: right.chart.topAnchor).isActive = true
    }

    override func refresh() { left.refresh(); right.refresh() }

    private func alignCharts() {
        let charts = [left.chart, right.chart]
        let count = max(2, left.chart.points.count, right.chart.points.count)
        let peak = charts.flatMap(\.points).flatMap(\.values).compactMap { $0 }.filter(\.isFinite).max() ?? 0
        for chart in charts {
            chart.sharedSlotCount = count
            chart.sharedMaximum = max(1, peak)
        }
    }
}
