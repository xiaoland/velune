import AppKit

@MainActor final class PaneSplitView: NSSplitView {
    var fractions: [Double]
    var path: [Int] = []
    var resized: (([Int], [Double]) -> Void)?
    private let minimumLength: CGFloat
    private lazy var rules = SplitViewRules(
        minimum: { [unowned self] in minimumCoordinate(ofSubviewAt: $0) },
        maximum: { [unowned self] in maximumCoordinate(ofSubviewAt: $0) },
        adjusts: { _ in true })

    init(axis: PaneSplit.Axis, fractions: [Double], minimumLength: CGFloat = 320) {
        self.fractions = fractions
        self.minimumLength = minimumLength
        super.init(frame: .zero)
        isVertical = axis == .horizontal
        dividerStyle = .thin
        delegate = rules
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var length: CGFloat { isVertical ? bounds.width : bounds.height }
    private var available: CGFloat { max(0, length - dividerThickness * CGFloat(max(0, subviews.count - 1))) }

    func applyShares() { resizeSubviews(withOldSize: bounds.size) }

    override func resizeSubviews(withOldSize oldSize: NSSize) {
        let count = subviews.count
        guard count > 0 else { return }
        guard available > 0 else { return super.resizeSubviews(withOldSize: oldSize) }
        let shares = fractions.count == count ? fractions : Array(repeating: 1 / Double(count), count: count)
        var offset: CGFloat = 0
        var proportion: CGFloat = 0
        for (index, view) in subviews.enumerated() {
            proportion += shares[index]
            let edge = index == count - 1 ? length : (available * proportion).rounded() + CGFloat(index) * dividerThickness
            let size = max(0, edge - offset)
            view.frame = isVertical ? NSRect(x: offset, y: 0, width: size, height: bounds.height)
                : NSRect(x: 0, y: offset, width: bounds.width, height: size)
            offset += size + dividerThickness
        }
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2, rules.isOnDivider(event, in: self) {
            resized?(path, Array(repeating: 1, count: subviews.count))
            return
        }
        let before = subviews.map { $0.frame.size }
        super.mouseDown(with: event)
        guard before != subviews.map({ $0.frame.size }), available > 0 else { return }
        let lengths = subviews.map { isVertical ? $0.frame.width : $0.frame.height }
        let total = lengths.reduce(0, +)
        guard total > 0 else { return }
        resized?(path, lengths.map { Double($0 / total) })
    }

    // 缩窗按用户保存的比例排版。拖动不能进一步压缩已不足最小尺寸的窗格，
    // 也不能在按下分隔线时把它推离当前位置。
    private func dragMinimum(_ frame: NSRect) -> CGFloat {
        min(minimumLength, isVertical ? frame.width : frame.height)
    }

    private func minimumCoordinate(ofSubviewAt dividerIndex: Int) -> CGFloat {
        let frame = subviews[dividerIndex].frame
        return (isVertical ? frame.minX : frame.minY) + dragMinimum(frame)
    }

    private func maximumCoordinate(ofSubviewAt dividerIndex: Int) -> CGFloat {
        let frame = subviews[dividerIndex + 1].frame
        return (isVertical ? frame.maxX : frame.maxY) - dividerThickness - dragMinimum(frame)
    }
}

@MainActor final class SplitViewRules: NSObject, NSSplitViewDelegate {
    private let minimum: (Int) -> CGFloat
    private let maximum: (Int) -> CGFloat
    private let adjusts: (NSView) -> Bool

    init(minimum: @escaping (Int) -> CGFloat, maximum: @escaping (Int) -> CGFloat,
         adjusts: @escaping (NSView) -> Bool) {
        self.minimum = minimum
        self.maximum = maximum
        self.adjusts = adjusts
    }

    func splitView(_ splitView: NSSplitView, constrainMinCoordinate proposedMinimumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        minimum(dividerIndex)
    }

    func splitView(_ splitView: NSSplitView, constrainMaxCoordinate proposedMaximumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        maximum(dividerIndex)
    }

    func splitView(_ splitView: NSSplitView, effectiveRect proposedEffectiveRect: NSRect, forDrawnRect drawnRect: NSRect, ofDividerAt dividerIndex: Int) -> NSRect {
        effectiveRect(drawnRect, in: splitView)
    }

    private func effectiveRect(_ rect: NSRect, in split: NSSplitView) -> NSRect {
        split.isVertical ? rect.insetBy(dx: -4, dy: 0) : rect.insetBy(dx: 0, dy: -4)
    }

    func isOnDivider(_ event: NSEvent, in split: NSSplitView) -> Bool {
        let point = split.convert(event.locationInWindow, from: nil)
        return split.subviews.dropLast().contains { view in
            var rect = view.frame
            if split.isVertical { rect.origin.x = rect.maxX; rect.size.width = split.dividerThickness }
            else { rect.origin.y = rect.maxY; rect.size.height = split.dividerThickness }
            return effectiveRect(rect, in: split).contains(point)
        }
    }

    func splitView(_ splitView: NSSplitView, shouldAdjustSizeOfSubview view: NSView) -> Bool { adjusts(view) }
}
