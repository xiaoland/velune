import UIKit

/// The window's editor grid, inspector and bottom drawer.
@MainActor
final class DetailViewController: UIViewController {
    let paneArea: PaneAreaViewController
    let bottom: DockAreaViewController
    private let handle = DockDivider(vertical: false, label: L10n.text("调整底部区域高度"))
    private var drawerHeight: NSLayoutConstraint!
    private var drawerBottom: NSLayoutConstraint!
    private var dragStart: CGFloat?
    private let panel = UIView()
    private weak var panelContent: UIViewController?

    init(controller: WorkspaceController) {
        paneArea = PaneAreaViewController(controller: controller)
        bottom = DockAreaViewController(.bottom, controller: controller)
        super.init(nibName: nil, bundle: nil)
        handle.drag = { [weak self] state, offset in self?.resizeDrawer(state, offset: offset, windowStore: controller.windowStore) }
        handle.reset = { controller.windowStore.mutate { $0.tools.bottomHeight = ToolWindowLayout.defaultHeight } }
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        addChild(paneArea)
        let content = paneArea.view!
        let safeArea = view.safeAreaLayoutGuide
        content.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(content)
        addChild(bottom)
        let drawer = bottom.view!
        drawer.translatesAutoresizingMaskIntoConstraints = false
        drawer.clipsToBounds = true
        view.addSubview(drawer)
        bottom.didMove(toParent: self)
        drawerHeight = drawer.heightAnchor.constraint(equalToConstant: 0)
        drawerHeight.priority = .defaultHigh
        drawerBottom = drawer.bottomAnchor.constraint(equalTo: safeArea.bottomAnchor)
        let room = drawer.topAnchor.constraint(greaterThanOrEqualTo: safeArea.topAnchor, constant: 120)
        room.priority = UILayoutPriority(999)
        panel.translatesAutoresizingMaskIntoConstraints = false
        panel.clipsToBounds = true
        view.addSubview(panel)
        let width = panel.widthAnchor.constraint(equalToConstant: 0)
        width.priority = .defaultHigh
        panelWidthConstraint = width
        let separator = UIView()
        separator.backgroundColor = .separator
        separator.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(separator)
        handle.isHidden = true
        handle.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(handle)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: safeArea.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: panel.leadingAnchor),
            content.topAnchor.constraint(equalTo: safeArea.topAnchor),
            content.bottomAnchor.constraint(equalTo: drawer.topAnchor),
            drawer.leadingAnchor.constraint(equalTo: safeArea.leadingAnchor),
            drawer.trailingAnchor.constraint(equalTo: panel.leadingAnchor),
            drawer.heightAnchor.constraint(greaterThanOrEqualToConstant: 0),
            drawerHeight, drawerBottom, room,
            handle.leadingAnchor.constraint(equalTo: drawer.leadingAnchor),
            handle.trailingAnchor.constraint(equalTo: drawer.trailingAnchor),
            handle.centerYAnchor.constraint(equalTo: drawer.topAnchor),
            handle.heightAnchor.constraint(equalToConstant: 18),
            panel.trailingAnchor.constraint(equalTo: safeArea.trailingAnchor),
            panel.topAnchor.constraint(equalTo: safeArea.topAnchor),
            panel.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            panel.widthAnchor.constraint(lessThanOrEqualTo: safeArea.widthAnchor, multiplier: 0.48),
            width,
            separator.trailingAnchor.constraint(equalTo: panel.leadingAnchor),
            separator.widthAnchor.constraint(equalToConstant: 1 / UIScreen.main.scale),
            separator.topAnchor.constraint(equalTo: panel.topAnchor),
            separator.bottomAnchor.constraint(equalTo: panel.bottomAnchor),
        ])
        paneArea.didMove(toParent: self)
    }

    private var panelWidthConstraint: NSLayoutConstraint?

    func setBottom(height: Double?) {
        loadViewIfNeeded()
        if handle.isHidden != (height == nil) {
            handle.isHidden = height == nil
            drawerBottom.isActive = false
            let edge = height == nil ? view.safeAreaLayoutGuide.bottomAnchor : view.keyboardLayoutGuide.topAnchor
            drawerBottom = bottom.view.bottomAnchor.constraint(equalTo: edge)
            drawerBottom.isActive = true
        }
        let target = height.map { max(bottom.minimumDrawerHeight, $0) } ?? 0
        if drawerHeight.constant != target { drawerHeight.constant = target }
    }

    private func resizeDrawer(_ state: UIGestureRecognizer.State, offset: CGFloat, windowStore: WindowStore) {
        switch state {
        case .began: dragStart = bottom.view.bounds.height
        case .changed, .ended:
            guard let start = dragStart else { return }
            let limit = bottom.view.frame.maxY - view.safeAreaLayoutGuide.layoutFrame.minY - 120
            drawerHeight.constant = max(bottom.minimumDrawerHeight, min(start - offset, limit))
            if state == .ended {
                dragStart = nil
                windowStore.mutate { $0.tools.bottomHeight = drawerHeight.constant }
            }
        case .cancelled, .failed:
            dragStart = nil
            setBottom(height: windowStore.layout.tools.bottomHeight)
        default: break
        }
    }

    /// The inspector docked at the trailing edge, beside the panes rather
    /// than over them. Pass nil to close it.
    func setInspector(_ content: UIViewController?, width: CGFloat, animated: Bool) {
        if let content, panelContent !== content {
            addChild(content)
            content.view.translatesAutoresizingMaskIntoConstraints = false
            panel.addSubview(content.view)
            NSLayoutConstraint.activate([
                content.view.leadingAnchor.constraint(equalTo: panel.leadingAnchor),
                content.view.topAnchor.constraint(equalTo: panel.topAnchor),
                content.view.bottomAnchor.constraint(equalTo: panel.bottomAnchor),
                content.view.trailingAnchor.constraint(equalTo: panel.trailingAnchor),
            ])
            content.didMove(toParent: self)
            panelContent = content
        } else if content == nil, let old = panelContent {
            old.willMove(toParent: nil)
            old.view.removeFromSuperview()
            old.removeFromParent()
            panelContent = nil
        }
        panelWidthConstraint?.constant = content == nil ? 0 : width
        let layout = { self.view.layoutIfNeeded() }
        if animated, view.window != nil { UIView.animate(withDuration: 0.25, animations: layout) } else { layout() }
    }
}

#if DEBUG
extension DetailViewController {
    var acceptancePanes: PaneAreaViewController { paneArea }
    var acceptanceDrawer: [String: Any] {
        ["frame": NSCoder.string(for: bottom.view.frame), "panel": NSCoder.string(for: panel.frame)]
    }
}
#endif
