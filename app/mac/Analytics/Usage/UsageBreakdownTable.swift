import AppKit
import VeluneBindings

@MainActor
final class UsageBreakdownTable {
    let content = AnalyticsTable([
        .init(L10n.text("分组"), 135), .init(L10n.text("来源"), 122), .init(L10n.text("输入 Token"), 88, numeric: true),
        .init(L10n.text("输出 Token"), 88, numeric: true), .init(L10n.text("计量覆盖"), 76, numeric: true),
        .init(L10n.text("估算费用"), 100, numeric: true), .init(L10n.text("费率覆盖"), 76, numeric: true),
        .init(L10n.text("缓存读"), 80, numeric: true), .init(L10n.text("缓存写"), 80, numeric: true), .init(L10n.text("推理"), 80, numeric: true),
    ], label: L10n.text("用量排行"))
    private(set) var ranking: [UsageRank] = []
    private(set) var origins: [String: String] = [:]

    func update(_ ranking: [UsageRank], source: ObservedSource, modelGrouping: Bool, routes: [QualityRank] = []) {
        self.ranking = ranking
        origins = [:]
        if modelGrouping {
            let byKey = Dictionary(grouping: routes, by: \.modelKey)
            let byProviderName = Dictionary(grouping: routes, by: \.providerName)
            let names = Dictionary(grouping: ranking, by: \.label)
            for row in ranking {
                let providers = byKey[row.key, default: []]
                if !providers.isEmpty {
                    origins[row.key] = providers.map { route in
                        let sameName = Set(byProviderName[route.providerName, default: []].map(\.providerId))
                        if route.providerName.isEmpty { return route.providerId }
                        return sameName.count > 1 ? L10n.text("{0}（{1}）", route.providerName, route.providerId) : route.providerName
                    }.joined(separator: " / ")
                } else if names[row.label, default: []].count > 1 {
                    origins[row.key] = row.key
                }
            }
        }
        content.table.tableColumns[1].isHidden = origins.isEmpty
        content.update(ranking.map { row in
            let totals = row.totals
            let inferred = totals.currentProjectCount > 0 ? L10n.text("（{value} 条按当前归属）", totals.currentProjectCount) : ""
            return [row.displayLabel + inferred, origins[row.key] ?? "—", AnalyticsFormat.tokens(totals.inputTokens),
                    AnalyticsFormat.tokens(totals.outputTokens), Self.coverage(totals),
                    AnalyticsFormat.costs(totals.costs),
                    source == .gateway ? Self.costCoverage(totals) : "—",
                    AnalyticsFormat.tokens(totals.cacheReadTokens), AnalyticsFormat.tokens(totals.cacheWriteTokens),
                    AnalyticsFormat.tokens(totals.reasoningTokens)]
        }, ids: ranking.map(\.key))
    }

    static func coverage(_ totals: UsageTotals) -> String { "\(totals.metered)/\(totals.observations)" }
    static func costCoverage(_ totals: UsageTotals) -> String { "\(totals.priced)/\(totals.observations)" }
}

extension UsageRank {
    // The core supplies a fallback label for observations with no grouping key.
    var displayLabel: String { key.isEmpty ? L10n.text(label) : label }
}
