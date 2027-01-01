import UIKit

/// A thin separator with a wider hit target. Only the completed gesture
/// commits a size to the window record.
@MainActor
final class DockDivider: UIView {
    private let line = UIView()
    private let vertical: Bool
    var drag: ((UIGestureRecognizer.State, CGFloat) -> Void)?
    var reset: (() -> Void)?

    init(vertical: Bool, label: String) {
        self.vertical = vertical
        super.init(frame: .zero)
        accessibilityLabel = label
        line.backgroundColor = .separator
        addSubview(line)
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        addGestureRecognizer(pan)
        let tap = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
        tap.numberOfTapsRequired = 2
        addGestureRecognizer(tap)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        let pixel = 1 / max(1, traitCollection.displayScale)
        line.frame = vertical
            ? CGRect(x: bounds.midX, y: 0, width: pixel, height: bounds.height)
            : CGRect(x: 0, y: bounds.midY, width: bounds.width, height: pixel)
    }

    @objc private func panned(_ gesture: UIPanGestureRecognizer) {
        let offset = gesture.translation(in: window)
        drag?(gesture.state, vertical ? offset.x : offset.y)
    }

    @objc private func doubleTapped() { reset?() }
}

@MainActor
final class DockAreaViewController: UIViewController {
    let side: DockSide
    private let controller: WorkspaceController
    private let strip = UIScrollView()
    private var tools: [ToolWindowKind: (content: UIViewController, header: ToolHeaderView)] = [:]
    private var kinds: [ToolWindowKind] = []
    private var weights: [CGFloat] = []
    private var dividers: [DockDivider] = []
    private var initialSizes: [CGFloat]?
    private var dragSizes: [CGFloat]?
    private var horizontal: Bool { side == .bottom }

    init(_ side: DockSide, controller: WorkspaceController) {
        self.side = side
        self.controller = controller
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        updateBackground()
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (area: DockAreaViewController, _) in
            area.view.setNeedsLayout()
        }
        strip.contentInsetAdjustmentBehavior = .never
        strip.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(strip)
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            strip.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            strip.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
            strip.topAnchor.constraint(equalTo: safe.topAnchor),
            strip.bottomAnchor.constraint(equalTo: keyboardEdge),
        ])
    }

    /// Only the sidebar column meets the keyboard itself. The detail already
    /// ends the bottom and right areas at its keyboard guide; a second guide
    /// here would add a priority-999 pull toward the keyboard that fights
    /// the bottom area's height.
    private var keyboardEdge: NSLayoutYAxisAnchor {
        side == .left ? view.keyboardLayoutGuide.topAnchor : view.safeAreaLayoutGuide.bottomAnchor
    }

    /// Under the list, the area above it (status bar) and around it takes
    /// the sidebar color, as a sidebar column does.
    private func updateBackground() {
        guard isViewLoaded else { return }
        view.backgroundColor = kinds.first == .list ? SidebarViewController.background : .systemBackground
    }

    func content(_ kind: ToolWindowKind) -> UIViewController? { tools[kind]?.content }

    #if DEBUG
    func visibleHeader(_ kind: ToolWindowKind) -> ToolHeaderView? {
        guard let header = tools[kind]?.header, !header.isHidden, !header.frame.isEmpty else { return nil }
        return header
    }
    #endif

    /// Detach before installing elsewhere. In particular, there is only one
    /// navigation stack carrying the list and its search controller.
    func removeTools(except next: [ToolWindowKind]) {
        for kind in kinds where !next.contains(kind) {
            guard let (old, header) = tools.removeValue(forKey: kind) else { continue }
            header.removeFromSuperview()
            if let navigation = old as? UINavigationController {
                (navigation.viewControllers.first as? ConversationInspectorViewController)?.setInspectorVisible(false)
            }
            old.willMove(toParent: nil)
            old.view.removeFromSuperview()
            old.removeFromParent()
        }
    }

    func apply(_ next: [ToolWindowKind], layout: ToolWindowLayout, make: (ToolWindowKind) -> UIViewController) {
        let shares = next.map { CGFloat(layout[$0].weight) }
        guard kinds != next || weights != shares else { return }
        loadViewIfNeeded()
        weights = shares
        initialSizes = nil
        dragSizes = nil
        if kinds != next {
            kinds = next
            updateBackground()
            for kind in kinds where tools[kind] == nil {
                let child = make(kind)
                let root = (child as? UINavigationController)?.viewControllers.first
                let inspector = root as? ConversationInspectorViewController
                let sidebar = root as? SidebarViewController
                let header = ToolHeaderView(kind: kind, controller: controller,
                    primary: kind == .backgroundTasks ? inspector?.dockTaskButton : sidebar?.dockPrimaryAction,
                    menuButton: sidebar?.dockMenuButton) { [weak inspector, weak sidebar] in
                    if let sidebar { return sidebar.dockMenuItems() }
                    return inspector?.dockTaskActions ?? []
                }
                if kind != .list { inspector?.subjectHandler = { [weak header] text, reveal in header?.setSubject(text, reveal: reveal) } }
                tools[kind] = (child, header)
                strip.addSubview(header)
                addChild(child)
                strip.addSubview(child.view)
                child.didMove(toParent: self)
                inspector?.setInspectorVisible(true)
            }
            dividers.forEach { $0.removeFromSuperview() }
            dividers = kinds.indices.dropLast().map { index in
                let divider = DockDivider(vertical: horizontal, label: L10n.text("调整工具大小"))
                divider.drag = { [weak self] state, offset in self?.resize(index, state: state, offset: offset) }
                divider.reset = { [weak self] in self?.equalize() }
                strip.addSubview(divider)
                return divider
            }
        }
        view.setNeedsLayout()
    }

    private let listHeight: CGFloat = 216
    var minimumDrawerHeight: CGFloat { kinds.contains(.list) ? listHeight : ToolWindowLayout.minimumHeight }

    private func minimum(_ kind: ToolWindowKind) -> CGFloat {
        if horizontal { return kind == .outline || kind == .agents ? 160 : 230 }
        let minimum = kind == .list ? listHeight : kind == .composer ? ToolWindowLayout.minimumHeight : 124
        return minimum + (showsHeader(kind) ? headerHeight - ToolHeaderView.minimumHeight : 0)
    }

    private var headerHeight: CGFloat { ToolHeaderView.height(for: traitCollection) }

    private func showsHeader(_ kind: ToolWindowKind) -> Bool {
        if !horizontal { return controller.usesDocks }
        return kind != .list && (kinds.count > 1 || kind == .backgroundTasks)
    }

    /// Divide available space by weight, reserving a usable minimum for
    /// smaller tools. If none can shrink further the strip scrolls.
    private func sizes() -> [CGFloat] {
        var result = kinds.map(minimum)
        var room = max(horizontal ? strip.bounds.width : strip.bounds.height, result.reduce(0, +))
        var remaining = Array(kinds.indices)
        while !remaining.isEmpty {
            let total = remaining.reduce(CGFloat.zero) { $0 + weights[$1] }
            if let fixed = remaining.first(where: { room * weights[$0] / total < result[$0] }) {
                room -= result[fixed]
                remaining.removeAll { $0 == fixed }
            } else {
                for index in remaining { result[index] = room * weights[index] / total }
                break
            }
        }
        return result
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let sizes = dragSizes ?? sizes()
        let bounds = strip.bounds
        var offset: CGFloat = 0
        for (index, kind) in kinds.enumerated() {
            let length = sizes[index]
            let frame = horizontal
                ? CGRect(x: offset, y: 0, width: length, height: bounds.height)
                : CGRect(x: 0, y: offset, width: bounds.width, height: length)
            let titled = showsHeader(kind)
            let (header, body) = frame.divided(atDistance: titled ? headerHeight : 0, from: .minYEdge)
            tools[kind]?.header.isHidden = !titled
            tools[kind]?.header.frame = header
            tools[kind]?.content.view.frame = body
            offset += length
            if index < dividers.count {
                dividers[index].frame = horizontal
                    ? CGRect(x: offset - 9, y: 0, width: 18, height: bounds.height)
                    : CGRect(x: 0, y: offset - 9, width: bounds.width, height: 18)
            }
        }
        let size = horizontal ? CGSize(width: offset, height: bounds.height) : CGSize(width: bounds.width, height: offset)
        if strip.contentSize != size { strip.contentSize = size }
    }

    func reveal(_ kind: ToolWindowKind) {
        guard let tool = tools[kind] else { return }
        view.layoutIfNeeded()
        strip.scrollRectToVisible(tool.header.frame.union(tool.content.view.frame), animated: false)
    }

    private func resize(_ index: Int, state: UIGestureRecognizer.State, offset: CGFloat) {
        switch state {
        case .began: initialSizes = sizes()
        case .changed, .ended:
            guard var lengths = initialSizes else { return }
            let pair = lengths[index] + lengths[index + 1]
            lengths[index] = min(pair - minimum(kinds[index + 1]), max(minimum(kinds[index]), lengths[index] + offset))
            lengths[index + 1] = pair - lengths[index]
            if state == .ended {
                let scale = weights.reduce(0, +) / lengths.reduce(0, +)
                controller.windowStore.mutate { layout in
                    for (kind, size) in zip(kinds, lengths) { layout.tools[kind].weight = Double(size * scale) }
                }
                initialSizes = nil
            }
            dragSizes = state == .ended ? nil : lengths
        case .cancelled, .failed:
            initialSizes = nil
            dragSizes = nil
        default: break
        }
        view.setNeedsLayout()
    }

    private func equalize() {
        controller.windowStore.mutate { layout in
            for kind in kinds { layout.tools[kind].weight = 1 }
        }
    }
}
