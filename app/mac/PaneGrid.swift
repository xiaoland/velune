import AppKit
import Combine

@MainActor final class PaneGridView: NSView {
    private weak var model: ConversationWindowModel?
    private let previewEmpty: Bool
    private var panes: [UUID: PaneViewController] = [:]
    weak var controller: SplitPaneContainerViewController?
    private var applied: PaneLayout?
    private var root: NSView?

    init(window: ConversationWindowModel, previewEmpty: Bool) {
        model = window
        self.previewEmpty = previewEmpty
        super.init(frame: .zero)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var isFlipped: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil {
            model?.paneGrid = self
            model?.detached.sync()
        } else if model?.paneGrid === self {
            model?.paneGrid = nil
        }
    }

    func paneView(_ id: UUID) -> NSView? { panes[id]?.view }

    func apply(_ layout: PaneLayout, groups: Set<UUID>) {
        guard layout != applied || panes.keys.contains(where: { !groups.contains($0) }) else { return }
        defer { applied = layout }
        if let applied, let root, Self.sameShape(applied, layout) {
            update(root, to: layout)
            return
        }
        let previous = root
        let next = makeNode(for: layout, path: [])
        next.frame = bounds
        next.autoresizingMask = [.width, .height]
        addSubview(next)
        fill(next, with: layout)
        if let previous, previous !== next, previous.superview === self { previous.removeFromSuperview() }
        root = next
        for id in panes.keys where !layout.paneIDs.contains(id) {
            guard let pane = panes.removeValue(forKey: id) else { continue }
            pane.view.removeFromSuperview()
            pane.removeFromParent()
        }
    }

    private static func sameShape(_ a: PaneLayout, _ b: PaneLayout) -> Bool {
        switch (a, b) {
        case (.pane(let x), .pane(let y)): x == y
        case (.split(let x), .split(let y)):
            x.axis == y.axis && x.children.count == y.children.count && zip(x.children, y.children).allSatisfy(sameShape)
        default: false
        }
    }

    private func update(_ view: NSView, to layout: PaneLayout) {
        guard case .split(let split) = layout, let splitView = view as? PaneSplitView else { return }
        if splitView.fractions != split.fractions {
            splitView.fractions = split.fractions
            splitView.applyShares()
        }
        for (child, node) in zip(splitView.subviews, split.children) { update(child, to: node) }
    }

    private func makeNode(for layout: PaneLayout, path: [Int]) -> NSView {
        switch layout {
        case .pane(let id): return pane(id)
        case .split(let split):
            let view = PaneSplitView(axis: split.axis, fractions: split.fractions)
            view.path = path
            view.resized = { [weak self] path, fractions in self?.model?.resize(at: path, fractions: fractions) }
            return view
        }
    }

    private func fill(_ view: NSView, with layout: PaneLayout) {
        guard case .split(let split) = layout, let splitView = view as? PaneSplitView else { return }
        for (index, child) in split.children.enumerated() {
            let node = makeNode(for: child, path: splitView.path + [index])
            splitView.addSubview(node)
            fill(node, with: child)
        }
        splitView.applyShares()
    }

    private func pane(_ id: UUID) -> NSView {
        if let pane = panes[id] { return pane.view }
        guard let model, let pane = model.panes[id] else { return NSView() }
        let child = PaneViewController(window: model, pane: pane, previewEmpty: previewEmpty)
        controller?.addChild(child)
        panes[id] = child
        return child.view
    }
}

@MainActor final class SplitPaneContainerViewController: NSViewController {
    let grid: PaneGridView
    private let model: ConversationWindowModel
    private var subscriptions = Set<AnyCancellable>()
    private var scheduled = false

    init(window: ConversationWindowModel, previewEmpty: Bool) {
        model = window
        grid = PaneGridView(window: window, previewEmpty: previewEmpty)
        super.init(nibName: nil, bundle: nil)
        grid.controller = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = grid
        model.$workspace.dropFirst().sink { [weak self] _ in self?.scheduleLayout() }.store(in: &subscriptions)
        model.$panes.dropFirst().sink { [weak self] _ in self?.scheduleLayout() }.store(in: &subscriptions)
        grid.apply(model.layout, groups: Set(model.panes.keys))
    }

    private func scheduleLayout() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            scheduled = false
            grid.apply(model.layout, groups: Set(model.panes.keys))
        }
    }
}
