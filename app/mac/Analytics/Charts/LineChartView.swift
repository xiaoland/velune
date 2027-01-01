import AppKit

final class LineChartView: ChartReadout {
    var referenceLines: [Double] = [0.4, 0.5]
    var sharedMaximum = 1.0 { didSet { needsDisplay = true } }
    private var maximum: Double {
        max(sharedMaximum, points.flatMap(\.values).compactMap { $0 }.filter(\.isFinite).max() ?? 0)
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard plot.width > 0, plot.height > 0 else { return }
        let maximum = maximum
        drawAxes(maximum: maximum) { $0.formatted(.percent.precision(.fractionLength(0))) }
        for reference in referenceLines {
            let y = plot.minY + plot.height * reference / maximum
            let line = NSBezierPath()
            line.move(to: NSPoint(x: plot.minX, y: y))
            line.line(to: NSPoint(x: plot.maxX, y: y))
            line.setLineDash([4, 3], count: 2, phase: 0)
            NSColor.systemOrange.withAlphaComponent(0.8).setStroke()
            line.stroke()
            drawText(reference.formatted(.percent.precision(.fractionLength(0))), at: NSPoint(x: plot.maxX - 24, y: y + 1))
        }
        let line = NSBezierPath()
        line.lineWidth = 2
        var previous: Int?
        for (i, point) in points.enumerated() {
            guard let value = point.values.first ?? nil, value.isFinite else {
                previous = nil
                continue
            }
            let coordinate = NSPoint(x: x(i), y: plot.minY + plot.height * value / maximum)
            let joinsPrevious = previous.map { points[$0].segment == point.segment } ?? false
            if joinsPrevious {
                line.line(to: coordinate)
            } else {
                line.move(to: coordinate)
            }
            let next = i + 1
            let joinsNext = points.indices.contains(next) && points[next].segment == point.segment &&
                ((points[next].values.first ?? nil)?.isFinite == true)
            if point.marked || activeIndex == i || points.count < 40 || (!joinsPrevious && !joinsNext) {
                let radius: CGFloat = point.marked || activeIndex == i ? 4 : 2.5
                (point.marked ? NSColor.systemOrange : NSColor.controlAccentColor).setFill()
                NSBezierPath(ovalIn: CGRect(x: coordinate.x - radius, y: coordinate.y - radius, width: radius * 2, height: radius * 2)).fill()
            }
            previous = i
        }
        NSColor.controlAccentColor.setStroke()
        line.stroke()
        drawSelection()
    }
}
