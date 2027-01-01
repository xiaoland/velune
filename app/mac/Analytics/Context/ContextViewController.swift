import AppKit
import VeluneBindings

@MainActor
final class ContextViewController: ContextTopTable {
    private let metrics = AnalyticsPage.label("")
    private let metricsError = AnalyticsPage.label("")
    private let metricRead = LatestAnalyticsRead()

    override func addSummary() {
        let compare = Self.button(L10n.text("Harness 对比…")) { [weak self] in
            guard let self else { return }
            push(HarnessComparisonController(analytics, scope: scope))
        }
        add(Self.row([metrics, NSView(), compare]))
        add(metricsError)
        metricsError.isHidden = true
    }

    override func refresh() {
        super.refresh()
        metricRead.load(.context(scope: scope), using: analytics.read) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(.context(let value)):
                let pressure = AnalyticsFormat.ratio(value.highPressure, value.occupancyObserved)
                metrics.stringValue = L10n.text("高压轮次 {0}（{1}/{2}）    压缩 {3}    冷重载候选 {4}", pressure, value.highPressure, value.occupancyObserved, value.compactions, value.coldReloadCandidates)
                metricsError.isHidden = true
            case .failure(let error):
                metricsError.stringValue = L10n.diagnostic(error.localizedDescription)
                metricsError.isHidden = false
            default: break
            }
        }
    }
}
