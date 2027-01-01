import AppKit
import Combine

@MainActor final class DockAreaViewController: NSViewController {
    private let model: ConversationWindowModel
    private let side: DockSide
    private var childrenByKind: [ToolWindowKind: DockedToolController] = [:]
    private struct Dock: Equatable {
        let kinds: [ToolWindowKind]
        let weights: [ToolWindowKind: Double]

        init(_ layout: ToolWindowLayout, side: DockSide) {
            kinds = layout.kept(in: side)
            weights = Dictionary(uniqueKeysWithValues: kinds.map { ($0, layout[$0].weight) })
        }
    }

    private var appliedKinds: [ToolWindowKind]?
    private var split: PaneSplitView?
    var splitView: NSSplitView? { split }
    private var subscription: AnyCancellable?
    private var heightWatch: AnyCancellable?
    private let flexible = NSView()
    private let stack = NSStackView()
    private var composerHeight: NSLayoutConstraint?

    init(window: ConversationWindowModel, side: DockSide) {
        model = window
        self.side = side
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let root = NSView()
        if side == .left { root.identifier = .init("conversation-sidebar-column") }
        stack.orientation = .vertical
        stack.alignment = .width
        stack.distribution = .fill
        stack.spacing = 0
        stack.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: root.leadingAnchor), stack.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            stack.topAnchor.constraint(equalTo: root.safeAreaLayoutGuide.topAnchor), stack.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        flexible.setContentHuggingPriority(.defaultLow, for: .vertical)
        stack.addArrangedSubview(flexible)
        flexible.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        view = root
        subscription = model.toolLayouts.observeChanges({ [side] in Dock($0, side: side) }) { [weak self] dock in
            self?.apply(dock)
        }
        heightWatch = model.$composerMinimumHeight.removeDuplicates()
            .combineLatest(AppearancePreferences.shared.$values.map { PaneChrome.barHeight(for: $0) }.removeDuplicates())
            .sink { [weak self] minimum, header in
                self?.composerHeight?.constant = minimum + header + PaneChrome.separatorHeight
        }
    }

    private func tool(_ kind: ToolWindowKind) -> DockedToolController {
        if let child = childrenByKind[kind] { return child }
        let child = DockedToolController(window: model, kind: kind, side: side)
        addChild(child)
        childrenByKind[kind] = child
        return child
    }

    private func apply(_ dock: Dock) {
        let kinds = dock.kinds
        let flex = side == .bottom || kinds.count <= 1 ? kinds : kinds.filter { $0 != .composer }
        let weights = flex.map { dock.weights[$0] ?? 1 }
        let total = weights.reduce(0, +)
        let fractions = total > 0 ? weights.map { $0 / total } : weights.map { _ in 1 / Double(max(weights.count, 1)) }
        defer { appliedKinds = kinds }
        if appliedKinds == kinds {
            if let split, split.fractions != fractions {
                split.fractions = fractions
                split.applyShares()
            }
            return
        }
        #if VELUNE_DEV_CHECKS
        ShellMotionUpdates.note(.dock)
        #endif
        let old = flexible.subviews
        split = nil
        let shown = kinds.map(tool)
        shown.forEach { $0.showHeader(side != .bottom || kinds.count > 1) }
        if flex.count > 1 {
            let next = PaneSplitView(axis: side == .bottom ? .horizontal : .vertical, fractions: fractions, minimumLength: 120)
            next.resized = { [weak self] _, shares in
                self?.model.tools.setWeights(Dictionary(uniqueKeysWithValues: zip(flex, shares)))
            }
            flexible.fill(with: next)
            for kind in flex { next.addSubview(tool(kind).view) }
            next.applyShares()
            split = next
        } else if let kind = flex.first {
            flexible.fill(with: tool(kind).view)
        }
        let composer = side != .bottom && kinds.count > 1 && kinds.contains(.composer) ? tool(.composer).view : nil
        for view in stack.arrangedSubviews where view !== flexible && view !== composer {
            stack.removeArrangedSubview(view)
            if view.superview === stack { view.removeFromSuperview() }
            composerHeight?.isActive = false
            composerHeight = nil
        }
        if let composer, !stack.arrangedSubviews.contains(where: { $0 === composer }) {
            stack.addArrangedSubview(composer)
            composerHeight = composer.heightAnchor.constraint(equalToConstant: model.composerMinimumHeight + PaneChrome.barHeight + PaneChrome.separatorHeight)
            composerHeight?.priority = .defaultHigh
            composerHeight?.isActive = true
            childrenByKind[.composer]?.heightChanged = { [weak self] height in
                self?.composerHeight?.constant = height + PaneChrome.barHeight + PaneChrome.separatorHeight
            }
        }
        for view in old where view.superview === flexible && view !== split && view !== flex.first.flatMap({ childrenByKind[$0]?.view }) {
            view.removeFromSuperview()
        }
        for kind in Array(childrenByKind.keys) where !kinds.contains(kind) {
            guard let child = childrenByKind.removeValue(forKey: kind) else { continue }
            child.view.removeFromSuperview()
            child.removeFromParent()
        }
    }
}

@MainActor private final class DockedToolController: NSViewController {
    private let content: NSViewController
    private let titleBar: ToolHeaderView
    private var stack: NSStackView!
    private let measurement = ToolContentMeasurement()
    var heightChanged: ((CGFloat) -> Void)? {
        get { measurement.changed }
        set { measurement.changed = newValue }
    }

    init(window: ConversationWindowModel, kind: ToolWindowKind, side: DockSide) {
        let bar = ToolHeaderView(window: window, kind: kind)
        titleBar = bar
        let measurement = self.measurement
        let publishActions: (([WorkspaceActionButton]) -> Void)? = side == .bottom ? nil : { [weak bar] in bar?.setActions($0) }
        let follows = [.outline, .agents, .backgroundTasks, .sessionInfo].contains(kind)
        content = ToolContentFactory.make(kind, window: window, presentation: .dock(side),
                                          height: kind == .composer && side != .bottom ? { measurement.changed?($0) } : nil,
                                          dockActions: publishActions,
                                          dockSummary: side == .bottom ? nil : { [weak bar] in bar?.setSummary($0) },
                                          following: follows ? { [weak bar, weak window] target in
                                              bar?.setSubject(target, reveal: { [weak window] in window?.reveal($0) })
                                          } : nil)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        addChild(content)
        let root = NSView()
        stack = NSStackView(views: [titleBar, content.view])
        ToolUI.width(titleBar, in: stack)
        ToolUI.width(content.view, in: stack)
        stack.orientation = .vertical
        stack.alignment = .width
        stack.distribution = .fill
        stack.spacing = 0
        stack.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: root.leadingAnchor), stack.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            stack.topAnchor.constraint(equalTo: root.topAnchor), stack.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        view = root
    }

    func showHeader(_ show: Bool) {
        _ = view
        titleBar.isHidden = !show
    }
}

@MainActor private final class ToolContentMeasurement {
    var changed: ((CGFloat) -> Void)?
}
