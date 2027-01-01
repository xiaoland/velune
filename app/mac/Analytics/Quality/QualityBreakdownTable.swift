import AppKit
import VeluneBindings

@MainActor
final class QualityBreakdownTable {
    let content = AnalyticsTable([
        .init(L10n.text("提供商 / 模型"), 144), .init(L10n.text("尝试"), 46, numeric: true), .init(L10n.text("完成率"), 58, numeric: true),
        .init("TTFT P50 / P95", 109, numeric: true), .init(L10n.text("生成 tok/s P50 / P95"), 139, numeric: true),
        .init(L10n.text("耗时 P95"), 78, numeric: true), .init(L10n.text("有效 Token/s"), 98, numeric: true)
    ], label: L10n.text("提供商与模型质量"))
    private(set) var rows: [QualityRank] = []

    func update(_ rows: [QualityRank]) {
        self.rows = rows
        content.update(rows.map {
            let totals = $0.totals
            let provider = $0.providerName.isEmpty ? L10n.text("提供商未知") : $0.providerName
            let model = $0.modelId.isEmpty ? L10n.text("模型未知") : $0.modelId
            return ["\(provider) / \(model)", AnalyticsFormat.number(totals.requestCount),
                    AnalyticsFormat.ratio(totals.completedCount, totals.requestCount),
                    "\(AnalyticsFormat.number(totals.firstOutputP50Ms)) / \(AnalyticsFormat.ms(totals.firstOutputP95Ms))",
                    "\(AnalyticsFormat.decimal($0.generationP50)) / \(AnalyticsFormat.decimal($0.generationP95))",
                    AnalyticsFormat.ms(totals.elapsedP95Ms), AnalyticsFormat.rate(totals.outputTokensPerSecond)]
        }, ids: rows.map { $0.providerId + "/" + $0.modelKey })
    }
}
