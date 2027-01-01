import AppKit

@MainActor final class EditorColumnView: NSView {
    let grid: PaneGridView
    private let split = BottomSplitView()
    private weak var model: ConversationWindowModel?
    let bottom: DockAreaViewController

    init(window: ConversationWindowModel, grid: PaneGridView, bottom: DockAreaViewController) {
        model = window
        self.grid = grid
        self.bottom = bottom
        super.init(frame: .zero)
        split.frame = bounds
        split.autoresizingMask = [.width, .height]
        addSubview(split)
        split.addSubview(grid)
        split.resized = { [weak self] height in self?.model?.tools.bottomHeight = height }
        split.reset = { [weak self] in self?.model?.tools.bottomHeight = ToolWindowLayout().bottomHeight }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    var bottomArea: NSView? { bottom.isViewLoaded && bottom.view.superview === split ? bottom.view : nil }

    func apply(bottom: Bool, height: Double, minimum: CGFloat) {
        let changedMinimum = split.bottomMinimum != minimum
        split.bottomMinimum = minimum
        if bottom {
            let view = self.bottom.view
            if view.superview !== split { split.addSubview(view) }
        } else { bottomArea?.removeFromSuperview() }
        if changedMinimum || split.bottomHeight != CGFloat(height) || split.needsShares {
            split.bottomHeight = CGFloat(height)
            split.applyHeight()
        }
    }
}

@MainActor final class BottomSplitView: NSSplitView {
    var bottomHeight: CGFloat = 220
    var bottomMinimum: CGFloat = 0
    var resized: ((Double) -> Void)?
    var reset: (() -> Void)?
    private static let editorMinimum: CGFloat = 200
    private var laidOutCount = 0
    private lazy var rules = SplitViewRules(
        minimum: { [unowned self] _ in dividerRange.lowerBound },
        maximum: { [unowned self] _ in dividerRange.upperBound },
        adjusts: { [unowned self] view in view === subviews.first })

    override init(frame: NSRect) {
        super.init(frame: frame)
        isVertical = false
        dividerStyle = .thin
        delegate = rules
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    var needsShares: Bool { laidOutCount != subviews.count }

    private var dividerRange: ClosedRange<CGFloat> {
        let maximum = max(0, bounds.height - dividerThickness - bottomMinimum)
        return min(Self.editorMinimum, maximum)...maximum
    }

    func applyHeight() { resizeSubviews(withOldSize: bounds.size) }

    override func resizeSubviews(withOldSize oldSize: NSSize) {
        laidOutCount = subviews.count
        guard let editor = subviews.first else { return }
        guard subviews.count > 1 else {
            editor.frame = bounds
            return
        }
        let room = bounds.height - dividerThickness
        guard room > 0 else { return super.resizeSubviews(withOldSize: oldSize) }
        let range = dividerRange
        let top = min(range.upperBound, max(range.lowerBound, room - bottomHeight))
        let bottom = room - top
        editor.frame = NSRect(x: 0, y: 0, width: bounds.width, height: top)
        subviews[1].frame = NSRect(x: 0, y: top + dividerThickness, width: bounds.width, height: bottom)
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2, rules.isOnDivider(event, in: self) {
            reset?()
            return
        }
        let before = subviews.last?.frame.height
        super.mouseDown(with: event)
        guard subviews.count > 1, subviews[1].frame.height != before else { return }
        resized?(Double(subviews[1].frame.height))
    }
}
