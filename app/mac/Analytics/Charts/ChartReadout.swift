import AppKit

struct AnalyticsChartPoint {
    let id: String
    let label: String
    let values: [Double?]
    let detail: String
    var segment: String? = nil
    var marked = false
}

@MainActor
class ChartReadout: NSView {
    static let seriesColors: [NSColor] = [.controlAccentColor, .systemTeal, .systemOrange, .systemPurple]
    let chartLabel: String
    var onDrill: ((AnalyticsChartPoint) -> Void)?
    var onReadout: ((String) -> Void)?
    var onPin: ((Int) -> Void)?
    var sharedSlotCount = 0 { didSet { needsDisplay = true } }
    private(set) var points: [AnalyticsChartPoint] = []
    private(set) var pinnedIndex: Int?
    private(set) var hoverIndex: Int?
    private var pressedIndex: Int?
    private var chartTrackingArea: NSTrackingArea?
    var activeIndex: Int? { hoverIndex ?? pinnedIndex }
    var plot: NSRect {
        NSRect(x: 43, y: 27, width: max(0, bounds.width - 60), height: max(0, bounds.height - 42))
    }

    init(label: String) {
        chartLabel = label
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.slider)
        setAccessibilityLabel(label)
        setAccessibilityHelp(L10n.text("使用方向键选择数据点，按回车查看详情。"))
        setContentHuggingPriority(.defaultHigh, for: .vertical)
        setContentCompressionResistancePriority(.defaultHigh, for: .vertical)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override var acceptsFirstResponder: Bool { true }

    func setPoints(_ values: [AnalyticsChartPoint]) {
        let pinned = pinnedIndex.map { points[$0].id }
        pressedIndex = nil
        points = values
        hoverIndex = nil
        pinnedIndex = pinned.flatMap { id in values.firstIndex { $0.id == id } }
        updateReadout()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let chartTrackingArea { removeTrackingArea(chartTrackingArea) }
        let area = NSTrackingArea(rect: .zero,
                                 options: [.inVisibleRect, .mouseEnteredAndExited, .mouseMoved, .activeInKeyWindow],
                                 owner: self, userInfo: nil)
        addTrackingArea(area)
        chartTrackingArea = area
    }

    private var slotCount: Int { max(1, points.count, sharedSlotCount) }

    func x(_ index: Int) -> CGFloat { plot.minX + (CGFloat(index) + 0.5) * plot.width / CGFloat(slotCount) }

    func index(at point: NSPoint) -> Int? {
        guard plot.contains(point), !points.isEmpty else { return nil }
        let index = Int((point.x - plot.minX) / plot.width * CGFloat(slotCount))
        return points.indices.contains(index) ? index : nil
    }

    override func mouseMoved(with event: NSEvent) {
        hover(at: convert(event.locationInWindow, from: nil))
    }

    func hover(at point: NSPoint) {
        let next = index(at: point)
        guard hoverIndex != next else { return }
        hoverIndex = next
        updateReadout()
    }

    override func mouseExited(with event: NSEvent) {
        hoverIndex = nil
        updateReadout()
    }

    override func mouseDown(with event: NSEvent) {
        pressedIndex = index(at: convert(event.locationInWindow, from: nil))
        if pressedIndex != nil { window?.makeFirstResponder(self) }
    }

    override func mouseUp(with event: NSEvent) {
        let pressed = pressedIndex
        pressedIndex = nil
        let point = convert(event.locationInWindow, from: nil)
        guard let pressed, pressed == index(at: point) else {
            hover(at: point)
            return
        }
        let drillPinnedPoint = event.clickCount == 2 && pressed == pinnedIndex
        pin(pressed)
        if drillPinnedPoint { drill() }
    }

    func pin(_ index: Int) {
        guard points.indices.contains(index) else { return }
        pinnedIndex = index
        hoverIndex = nil
        updateReadout()
        onPin?(index)
        NSAccessibility.post(element: self, notification: .valueChanged)
    }

    func clearPin() {
        guard pinnedIndex != nil else { return }
        pinnedIndex = nil
        updateReadout()
        NSAccessibility.post(element: self, notification: .valueChanged)
    }

    override func keyDown(with event: NSEvent) {
        switch event.keyCode {
        case 123, 125: step(-1)
        case 124, 126: step(1)
        case 36, 76: drill()
        default: super.keyDown(with: event)
        }
    }

    override func accessibilityPerformIncrement() -> Bool { step(1); return !points.isEmpty }
    override func accessibilityPerformDecrement() -> Bool { step(-1); return !points.isEmpty }
    override func accessibilityPerformPress() -> Bool {
        guard onDrill != nil, !points.isEmpty else { return false }
        drill()
        return true
    }

    func step(_ offset: Int) {
        guard !points.isEmpty else { return }
        let origin = pinnedIndex ?? (offset > 0 ? -1 : points.count)
        pin(min(points.count - 1, max(0, origin + offset)))
    }

    func drill() {
        guard let index = activeIndex ?? points.indices.first else { return }
        onDrill?(points[index])
    }

    private func updateReadout() {
        let text = activeIndex.map { "\(points[$0].label)  \(points[$0].detail)" }
        setAccessibilityValue(text ?? (points.isEmpty ? L10n.text("无观测") : L10n.text("{value} 个数据点", points.count)))
        onReadout?(text ?? (points.isEmpty ? L10n.text("暂无观测") : L10n.text("选择数据点查看读数")))
        needsDisplay = true
    }

    func drawAxes(maximum: Double, minimum: Double = 0, label: (Double) -> String) {
        for fraction in [0.0, 0.5, 1.0] {
            let y = plot.minY + plot.height * fraction
            NSColor.separatorColor.setStroke()
            NSBezierPath.strokeLine(from: NSPoint(x: plot.minX, y: y), to: NSPoint(x: plot.maxX, y: y))
            drawText(label(minimum + (maximum - minimum) * fraction), at: NSPoint(x: 1, y: y - 6))
        }
        let stride = max(1, Int(ceil(Double(slotCount) / max(1, plot.width / 76))))
        for index in points.indices where index.isMultiple(of: stride) {
            let center = x(index)
            drawText(points[index].label, at: NSPoint(x: max(plot.minX, min(plot.maxX - 44, center - 16)), y: plot.minY - 20))
        }
    }

    func drawText(_ text: String, at point: NSPoint) {
        text.draw(at: point, withAttributes: [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 10, weight: .regular),
            .foregroundColor: NSColor.secondaryLabelColor,
        ])
    }

    func drawSelection() {
        guard let index = activeIndex else { return }
        let xpos = x(index)
        let path = NSBezierPath()
        path.move(to: NSPoint(x: xpos, y: plot.minY))
        path.line(to: NSPoint(x: xpos, y: plot.maxY))
        NSColor.labelColor.withAlphaComponent(0.55).setStroke()
        path.setLineDash([3, 3], count: 2, phase: 0)
        path.stroke()
    }
}
