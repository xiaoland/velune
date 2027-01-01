import AppKit

final class BarChartView: ChartReadout {
    var formatAxis: (Double) -> String = { $0.formatted(.number.notation(.compactName)) }

    var fixedYDomain: ClosedRange<Double>? { didSet { needsDisplay = true } }

    func legend(_ names: [String]) -> NSView {
        setAccessibilityLabel(([chartLabel] + names).joined(separator: L10n.text("，")))
        let items = names.enumerated().map { index, name in
            let key = NSImageView(image: NSImage(systemSymbolName: "square.fill", accessibilityDescription: nil)!)
            key.contentTintColor = Self.seriesColors[index % Self.seriesColors.count]
            key.setAccessibilityElement(false)
            let label = NSTextField(labelWithString: name)
            label.textColor = .secondaryLabelColor
            label.setContentHuggingPriority(.required, for: .horizontal)
            return AnalyticsPage.row([key, label])
        }
        return AnalyticsPage.row(items)
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard plot.width > 0, plot.height > 0 else { return }
        let values = points.flatMap(\.values).compactMap { $0 }.filter(\.isFinite)
        let domain = fixedYDomain ?? min(0, values.min() ?? 0)...max(1, values.max() ?? 0)
        let span = domain.upperBound - domain.lowerBound
        guard span.isFinite, span > 0 else { return }
        drawAxes(maximum: domain.upperBound, minimum: domain.lowerBound, label: formatAxis)
        func y(_ value: Double) -> CGFloat {
            let fraction = min(1, max(0, (value - domain.lowerBound) / span))
            return plot.minY + plot.height * fraction
        }
        let baseline = y(0)
        let slot = plot.width / CGFloat(max(1, points.count))
        let seriesCount = max(1, points.map { $0.values.count }.max() ?? 0)
        let width = min(24, max(1, (slot * 0.76 - CGFloat(seriesCount - 1) * 2) / CGFloat(seriesCount)))
        for (i, point) in points.enumerated() {
            let left = x(i) - (CGFloat(seriesCount) * (width + 2) - 2) / 2
            for (series, value) in point.values.enumerated() {
                guard let value, value.isFinite else { continue }
                let endpoint = y(value)
                let rect = NSRect(x: left + CGFloat(series) * (width + 2), y: min(baseline, endpoint),
                                  width: width, height: max(1, abs(endpoint - baseline)))
                Self.seriesColors[series % Self.seriesColors.count].withAlphaComponent(activeIndex == i ? 1 : 0.72).setFill()
                NSBezierPath(roundedRect: rect, xRadius: min(2, width / 2), yRadius: 2).fill()
            }
        }
        drawSelection()
    }
}
