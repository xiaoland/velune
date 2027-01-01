import AppKit
import VeluneBindings

@MainActor
final class SessionComparisonMetricsController: AnalyticsPage {
    override var pageTitle: String { L10n.text("会话对比指标") }
    private let left: ObservedSessionRank
    private let right: ObservedSessionRank
    private let table: AnalyticsTable

    init(_ analytics: AnalyticsStore, scope: ObservedScope, left: ObservedSessionRank, right: ObservedSessionRank) {
        self.left = left
        self.right = right
        table = AnalyticsTable([.init(L10n.text("指标"), 186), .init(left.label, 200), .init(right.label, 200)], label: L10n.text("会话对比指标"))
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: L10n.text("左侧 {0}\n右侧 {1}", left.label, right.label))
        add(table.scroll)
        add(status)
        refresh()
    }

    override func refresh() {
        status.stringValue = L10n.text("正在读取…")
        pageRead.load(.init(leftID: left.conversationId, rightID: right.conversationId, scope: scope),
                      using: analytics.sessionComparison) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error): status.stringValue = L10n.diagnostic(error.localizedDescription)
            case .success(nil): status.stringValue = L10n.text("所选会话缺少对比记录。")
            case .success(let report?): render(report)
            }
        }
    }

    private func render(_ report: SessionComparisonReport) {
        let a = values(report.left)
        let b = values(report.right)
        let names = [L10n.text("代理"), L10n.text("轮次 / 完成率"), L10n.text("首轮上下文占用"), L10n.text("峰值上下文占用"), L10n.text("充裕 / 预警 / 高压 / 未知"),
                     L10n.text("总耗时"), L10n.text("耗时 P50 / P95"), L10n.text("工具调用 / 失败率"), L10n.text("自动压缩 / 代理重试"),
                     L10n.text("缓存冷重载 / 未命中 Token"), L10n.text("网关覆盖"), L10n.text("网关输入 / 输出 / 缓存读"),
                     L10n.text("代理覆盖"), L10n.text("代理输入 / 输出 / 缓存读"), L10n.text("代理估算费用")]
        table.update(names.indices.map { [names[$0], a[$0], b[$0]] })
        status.stringValue = report.storageWarning.map(L10n.diagnostic) ?? ""
    }

    private func values(_ session: SessionAnalyticsSummary) -> [String] {
        let t = session.totals
        let zones: [AnalyticsContextZone] = [.smart, .caution, .high, .unknown]
        let counts = zones.map { zone in String(session.byContextZone.first { $0.contextZone == zone }?.totals.turnCount ?? 0) }
        let briefing = session.briefingTaxConfirmed ? AnalyticsFormat.ratio(session.briefingTaxRatio) : L10n.text("未确认")
        let peak = AnalyticsFormat.ratio(session.turns.compactMap(\.contextUtilizationRatio).max())
        let cost = t.harnessCostMicroUsd.map { value in
            (Double(value) / 1_000_000).formatted(.currency(code: "USD").precision(.fractionLength(2...4))) +
                L10n.text("（{value} 轮含快照）", t.harnessCostCoveredCount)
        } ?? "—"
        func tokenTriplet(_ input: UInt64?, _ output: UInt64?, _ cached: UInt64?) -> String {
            [input, output, cached].map(AnalyticsFormat.tokens).joined(separator: " / ")
        }
        return [session.runtimeNames.joined(separator: " / "),
                "\(t.turnCount) / \(AnalyticsFormat.ratio(t.completionRate))", briefing,
                session.turnsTruncated ? L10n.text("{value}（已展示轮次）", peak) : peak, counts.joined(separator: " / "),
                AnalyticsFormat.ms(t.totalWallMs), "\(AnalyticsFormat.ms(t.wallP50Ms)) / \(AnalyticsFormat.ms(t.wallP95Ms))",
                "\(t.toolCallCount) / \(AnalyticsFormat.ratio(t.toolFailedCount, t.toolCallCount))",
                "\(t.compactionCount) / \(t.runtimeRetryCount)",
                "\(session.cacheColdReloadCount) / \(AnalyticsFormat.tokens(session.cacheColdReloadUncachedTokens))",
                "\(t.gatewayUsageCoveredCount) / \(t.turnCount)", tokenTriplet(t.gatewayInputTokens, t.gatewayOutputTokens, t.gatewayCacheReadTokens),
                "\(t.harnessUsageCoveredCount) / \(t.turnCount)", tokenTriplet(t.harnessInputTokens, t.harnessOutputTokens, t.harnessCacheReadTokens), cost]
    }
}
