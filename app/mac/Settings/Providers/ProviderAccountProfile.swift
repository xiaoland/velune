import AppKit
import VeluneBindings

/// Date labels and exact token counts come from the reported values.
@MainActor func appendProviderAccountProfile(_ profile: ProviderAccountProfile, to form: SettingsFormView) {
    form.row(L10n.text("累计 Token"), ToolUI.label(profile.lifetimeTokens.map { AnalyticsFormat.tokens($0) } ?? L10n.text("未报告")))
    if let asOf = profile.statsAsOf { form.row(L10n.text("官方统计截至"), ToolUI.label(asOf)) }
    if let generated = profile.generatedAt { form.row(L10n.text("官方报表生成"), ToolUI.label(ProviderReportFormatting.timestamp(generated))) }
    if let daily = profile.daily, !daily.isEmpty {
        let content = SettingsFormView()
        let chart = BarChartView(label: L10n.text("按日期用量"))
        chart.setAccessibilityHelp(L10n.text("使用方向键选择日期，查看准确的 Token 数。"))
        chart.heightAnchor.constraint(equalToConstant: 160).isActive = true
        chart.formatAxis = { AnalyticsFormat.tokens(Int64(exactly: $0.rounded())) }
        let readout = ToolUI.label("", secondary: true, lines: 0)
        chart.onReadout = { [weak readout] in readout?.stringValue = $0 }
        chart.setPoints(daily.enumerated().map { index, day in
            AnalyticsChartPoint(id: "\(day.date)-\(index)", label: day.date, values: [Double(day.tokens)],
                detail: L10n.text("{value} Token", day.tokens.formatted()))
        })
        content.add(chart)
        content.add(readout)
        content.note(L10n.text("日期沿用提供商标签，来源未声明时区。"))
        for day in daily { content.row(day.date, ToolUI.label(AnalyticsFormat.tokens(day.tokens))) }
        form.disclosure(L10n.text("按日期用量（{value} 天）", daily.count), content: content)
    } else { form.note(profile.daily == nil ? L10n.text("未报告按日期用量") : L10n.text("此报告暂无按日期用量记录")) }
}
