import AppKit
import VeluneBindings

final class HarnessPayloadView: NSView {
    private let shares: [Double]
    private let colors: [NSColor]
    private static let palette: [(String, NSColor)] = [
        ("system", .systemIndigo), ("tools", .systemOrange), ("skills", .systemPink),
        ("memory", .systemPurple), ("files", .systemTeal), ("results", .systemGreen),
        ("chat", .systemBlue), ("upstream", .systemGray), ("held", .systemBrown),
    ]

    static func composition(_ parts: [PromptPart]) -> NSView {
        let items = palette.compactMap { key, color -> (String, NSColor, UInt64)? in
            guard let part = parts.first(where: { $0.kind == key }), part.tokens > 0 else { return nil }
            return (PromptSummary.name(key), color, part.tokens)
        }
        let total = items.reduce(0.0) { $0 + Double($1.2) }
        guard total > 0 else { return AnalyticsPage.label(L10n.text("没有可拆分的输入")) }
        let shares = items.map { Double($0.2) / total }
        let bar = HarnessPayloadView(shares: shares, colors: items.map(\.1))
        let stack = ToolUI.column([bar], spacing: 4)
        ToolUI.width(bar, in: stack)
        let labels: [NSView] = items.enumerated().map { i, item in
            let dot = ToolUI.label("●")
            dot.textColor = item.1
            dot.setContentHuggingPriority(.required, for: .horizontal)
            dot.setAccessibilityElement(false)
            let label = ToolUI.label("\(item.0) \(AnalyticsFormat.ratio(shares[i]))")
            label.font = .systemFont(ofSize: 12)
            label.toolTip = L10n.text("约 {value} Token", AnalyticsFormat.tokens(item.2))
            label.setAccessibilityHelp(label.toolTip)
            return ToolUI.row(dot, label, spacing: 4)
        }
        for start in stride(from: 0, to: labels.count, by: 4) {
            var cells: [NSView] = Array(labels[start ..< min(labels.count, start + 4)])
            while cells.count < 4 { cells.append(NSView()) }
            let line = AnalyticsPage.row(cells)
            line.distribution = .fillEqually
            stack.addArrangedSubview(line)
            ToolUI.width(line, in: stack)
        }
        return stack
    }

    static func summary(_ profile: HarnessProfile) -> NSView {
        let p = profile.payload
        let parts = [(L10n.text("系统与工具"), p.systemToolBytes), (L10n.text("当前输入"), p.currentInputBytes),
                     (L10n.text("历史"), p.historyBytes), (L10n.text("工具结果"), p.toolResultBytes)]
        let total = parts.reduce(0.0) { $0 + Double($1.1) }
        guard total > 0 else { return AnalyticsPage.label(L10n.text("没有可拆分的请求载荷")) }
        let shares = parts.map { Double($0.1) / total }
        let bar = HarnessPayloadView(shares: shares, colors: ChartReadout.seriesColors)
        let coverage = ToolUI.label(L10n.text("载荷字节，{0}/{1} 次", profile.payloadSamples, profile.gateway.requestCount), secondary: true)
        let labels = parts.enumerated().map { i, part in
            let mark = NSImageView(image: NSImage(systemSymbolName: "square.fill", accessibilityDescription: nil)!)
            mark.contentTintColor = ChartReadout.seriesColors[i]
            mark.setAccessibilityElement(false)
            let label = ToolUI.label("\(part.0) \(AnalyticsFormat.ratio(shares[i]))")
            label.font = .systemFont(ofSize: 12)
            label.toolTip = L10n.text("{0}  {1} 字节", part.0, part.1.formatted())
            return ToolUI.row(mark, label, spacing: 3)
        }
        let legend = AnalyticsPage.row([coverage, NSView()] + labels)
        let column = ToolUI.column([bar, legend], spacing: 5)
        ToolUI.width(bar, in: column)
        ToolUI.width(legend, in: column)
        return column
    }

    private init(shares: [Double], colors: [NSColor]) {
        self.colors = colors
        self.shares = shares
        super.init(frame: .zero)
        heightAnchor.constraint(equalToConstant: 9).isActive = true
        setAccessibilityElement(false)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath(roundedRect: bounds, xRadius: 4, yRadius: 4).addClip()
        var left = bounds.minX
        for (i, share) in shares.enumerated() {
            let width = share * bounds.width
            colors[i].setFill()
            NSRect(x: left, y: bounds.minY, width: width, height: bounds.height).fill()
            left += width
        }
    }
}
