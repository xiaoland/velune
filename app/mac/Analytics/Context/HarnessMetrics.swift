import AppKit
import VeluneBindings

@MainActor
enum HarnessMetrics {
    private static let headings = [L10n.text("观测样本 / 总数"), L10n.text("首轮 P50"), L10n.text("中位数"), L10n.text("峰值"), L10n.text("变化 P50"), L10n.text("缓存命中"), L10n.text("完成率")]

    static func activity(_ profile: HarnessProfile) -> String {
        var parts = [L10n.text("{value} 个会话", profile.sessions), L10n.text("{value} 轮", profile.turns)]
        if profile.gateway.requestCount > 0 {
            parts.append(L10n.text("网关尝试 {value} 次", String(profile.gateway.requestCount)))
        } else {
            parts.append(L10n.text("无网关记录"))
        }
        if profile.turns > 0 {
            parts += [L10n.text("工具调用 {value} 次", String(profile.toolCalls)), L10n.text("报告压缩 {value} 次", String(profile.compactions))]
        }
        if let low = profile.windowMin, let high = profile.windowMax {
            let window = low == high ? compactTokens(value: low) : "\(compactTokens(value: low))–\(compactTokens(value: high))"
            parts.append(L10n.text("窗口 {value}", window))
        }
        return parts.joined(separator: "　")
    }

    static func view(_ profile: HarnessProfile) -> NSView {
        let header = row(headings, header: true)
        let stack = ToolUI.column([header], spacing: 5)
        let totals = profile.gateway
        if totals.requestCount > 0 {
            stack.addArrangedSubview(values(L10n.text("请求输入"), profile.requestInput, count: totals.requestCount,
                                          cache: totals.cacheHitRatio, covered: totals.cacheHitEligibleCount,
                                          completed: totals.completedCount))
        }
        if profile.turns > 0 {
            stack.addArrangedSubview(values(L10n.text("轮末上下文"), profile.turnContext, count: profile.turns,
                                          cache: profile.turnCacheRatio, covered: profile.turnCacheSamples,
                                          completed: profile.completedTurns))
        }
        for line in stack.arrangedSubviews { ToolUI.width(line, in: stack) }
        return stack
    }

    private static func values(_ source: String, _ metric: HarnessDistribution, count: UInt64,
                               cache: Double?, covered: UInt64, completed: UInt64) -> NSView {
        let delta = metric.changeP50.map { ($0 > 0 ? "+" : $0 < 0 ? "−" : "") + compactTokens(value: $0.magnitude) }
        let hit = cache?.formatted(.percent.precision(.fractionLength(0...2)))
        let values: [String] = [
            "\(source)  \(metric.samples)/\(count)",
            metric.startP50.map(compactTokens) ?? "—", metric.typical.map(compactTokens) ?? "—",
            metric.peak.map(compactTokens) ?? "—", delta ?? "—", hit ?? "—", AnalyticsFormat.ratio(completed, count),
        ]
        let detail = [L10n.text("{0}已报告 {1} / {2} 个样本", source, metric.samples, count),
                      L10n.text("首轮样本 {0} 个，{1} Token", metric.startSamples, AnalyticsFormat.number(metric.startP50)),
                      "\(AnalyticsFormat.tokens(metric.typical)) Token", "\(AnalyticsFormat.tokens(metric.peak)) Token",
                      L10n.text("同会话、同模型的相邻变化，样本 {value} 对", String(metric.changeSamples)) + "  \(metric.changeP50?.formatted() ?? "—") Token",
                      L10n.text("已报告缓存读取的 {value} 个样本，按输入 Token 加权", covered), L10n.text("完成 {0} / {1}", completed, count)]
        let line = row(values, header: false)
        for (index, cell) in line.arrangedSubviews.enumerated() {
            cell.toolTip = detail[index]
            cell.setAccessibilityLabel(L10n.text("{0}：{1}", source, headings[index]))
            cell.setAccessibilityHelp(detail[index])
        }
        return line
    }

    private static func row(_ values: [String], header: Bool) -> NSStackView {
        let cells = values.enumerated().map { index, value in
            let label = ToolUI.label(value, secondary: header, lines: index == 0 ? 0 : 1)
            label.alignment = index == 0 ? .left : .right
            label.font = header ? .systemFont(ofSize: 11) : .monospacedDigitSystemFont(ofSize: 13, weight: .medium)
            return label
        }
        let line = AnalyticsPage.row(cells)
        line.distribution = .fill
        cells[0].widthAnchor.constraint(equalTo: line.widthAnchor, multiplier: 0.26).isActive = true
        for cell in cells.dropFirst(2) { cell.widthAnchor.constraint(equalTo: cells[1].widthAnchor).isActive = true }
        return line
    }
}
