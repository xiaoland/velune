import AppKit
import VeluneBindings

@MainActor
final class OutputRateController: AnalyticsPage {
    override var pageTitle: String { L10n.text("每日输出速率") }
    let chart = BarChartView(label: L10n.text("网关每日输出速率"))
    private let readout = AnalyticsPage.label("")
    private let days = AnalyticsTable([
        .init(L10n.text("日期"), 90), .init(L10n.text("有效 Token/s"), 111, numeric: true),
        .init(L10n.text("生成 Token/s"), 111, numeric: true), .init(L10n.text("有效速率覆盖"), 114, numeric: true),
        .init(L10n.text("生成速率覆盖"), 114, numeric: true),
    ], label: L10n.text("每日输出速率数据"))
    private(set) var buckets: [AnalyticsBucket] = []

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: L10n.text("有效速率从上游派发算到业务终态，含等待。纯生成速率从首输出算到业务终态。"))
        add(chart)
        chart.heightAnchor.constraint(equalToConstant: 128).isActive = true
        add(chart.legend([L10n.text("有效输出速率"), L10n.text("纯生成速率")]), fill: false)
        add(readout)
        add(days.scroll)
        add(status)
        chart.onReadout = { [weak self] in self?.readout.stringValue = $0 }
        chart.onDrill = { [weak self] point in
            guard let self, let bucket = buckets.first(where: { String($0.fromMs) == point.id }) else { return }
            open(bucket)
        }
        days.open = { [weak self] index in
            guard let self, buckets.indices.contains(index) else { return }
            open(buckets[index])
        }
        refresh()
    }

    override func refresh() {
        status.stringValue = L10n.text("正在读取…")
        let query = AnalyticsQuery(fromMs: scope.fromMs, toMs: scope.toMs, bucketBoundariesMs: scope.dayBoundariesMs,
                                   providerId: scope.providerId, modelRecordKey: scope.modelKey, requestLimit: 1)
        pageRead.load(query, using: analytics.gatewayReport) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error): status.stringValue = L10n.diagnostic(error.localizedDescription)
            case .success(let report): render(report)
            }
        }
    }

    private func render(_ report: AnalyticsReport) {
        buckets = report.trend
        chart.setPoints(buckets.map { day in
            let totals = day.totals
            let effective = AnalyticsFormat.rate(totals.outputTokensPerSecond)
            let generation = AnalyticsFormat.rate(totals.generationTokensPerSecond)
            return AnalyticsChartPoint(id: String(day.fromMs), label: AnalyticsFormat.day(day.fromMs),
                                       values: [totals.outputTokensPerSecond, totals.generationTokensPerSecond],
                                       detail: L10n.text("有效 {0}，纯生成 {1} Token/s", effective, generation))
        })
        days.update(buckets.map { day in
            let totals = day.totals
            return [AnalyticsFormat.day(day.fromMs), AnalyticsFormat.rate(totals.outputTokensPerSecond),
                    AnalyticsFormat.rate(totals.generationTokensPerSecond),
                    "\(totals.eligibleSpeedCount)/\(totals.requestCount)",
                    "\(totals.eligibleGenerationSpeedCount)/\(totals.requestCount)"]
        }, ids: buckets.map { String($0.fromMs) })
        status.stringValue = report.storageWarning.map(L10n.diagnostic) ?? (report.overview.eligibleSpeedCount == 0 ? L10n.text("该范围内暂无可计算的有效输出速率。") : "")
    }

    private func open(_ bucket: AnalyticsBucket) {
        var day = scope
        day.fromMs = bucket.fromMs
        day.toMs = bucket.toMs
        day.dayBoundariesMs = [bucket.fromMs, bucket.toMs]
        push(RequestsTableController(analytics, query: EvidenceQuery(scope: day, kind: .request, sort: .latency),
                                     label: AnalyticsFormat.day(bucket.fromMs)))
    }
}
