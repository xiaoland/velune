import AppKit
import Combine

@MainActor final class PaneViewController: NSViewController {
    private let model: ConversationWindowModel
    let pane: Pane
    private let previewEmpty: Bool
    private let tabs: TabBarView
    private let content = NSView()
    private var active: NSViewController?
    private weak var shown: EditorTab?
    private var changes = Set<AnyCancellable>()
    private var scheduled = false

    init(window: ConversationWindowModel, pane: Pane, previewEmpty: Bool) {
        model = window
        self.pane = pane
        self.previewEmpty = previewEmpty
        tabs = TabBarView(window: window, pane: pane)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let root = PaneDropView(model: model, pane: pane.id)
        let bar = PaneHeaderView(frame: .zero)
        bar.body.fill(with: tabs)
        bar.translatesAutoresizingMaskIntoConstraints = false
        content.translatesAutoresizingMaskIntoConstraints = false
        content.wantsLayer = true
        content.layer?.masksToBounds = true
        root.addSubview(bar)
        root.addSubview(content)
        NSLayoutConstraint.activate([
            bar.topAnchor.constraint(equalTo: root.safeAreaLayoutGuide.topAnchor), bar.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            content.topAnchor.constraint(equalTo: bar.bottomAnchor), content.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: root.trailingAnchor), content.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        view = root
        pane.objectWillChange.sink { [weak self] in self?.schedule() }.store(in: &changes)
        model.$workspace.dropFirst().sink { [weak self] _ in self?.schedule() }.store(in: &changes)
        AppearancePreferences.shared.$values.dropFirst().sink { [weak self] _ in self?.schedule() }.store(in: &changes)
        sync()
    }

    private func schedule() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            scheduled = false
            sync()
        }
    }

    private func sync() {
        tabs.update()
        let tab = pane.selected
        guard shown !== tab else { return }
        shown = tab
        active?.view.removeFromSuperview()
        active?.removeFromParent()
        if let conversation = tab as? ConversationTab {
            active = ConversationDetailViewController(window: model, tab: conversation, previewEmpty: previewEmpty)
        } else if let artifact = tab as? ArtifactTab {
            active = ArtifactViewController(tab: artifact)
        } else {
            active = nil
        }
        if let active {
            addChild(active)
            content.fill(with: active.view)
        }
    }
}

@MainActor private final class PaneDropView: NSView {
    private weak var model: ConversationWindowModel?
    private let pane: UUID
    private let highlight = NSView()
    private var zone: PaneDropZone?

    init(model: ConversationWindowModel, pane: UUID) {
        self.model = model
        self.pane = pane
        super.init(frame: .zero)
        registerForDraggedTypes(TabDrop.types)
        highlight.wantsLayer = true
        highlight.layer?.cornerRadius = 6
        highlight.layer?.borderWidth = 2
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { draggingUpdated(sender) }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        let point = convert(sender.draggingLocation, from: nil)
        let zone = TabDrop.zone(at: point, in: bounds, previous: self.zone)
        guard let url = TabDrop.url(from: sender.draggingPasteboard), let model,
              model.acceptsDrop(url, from: ListDragSource.shared.dragged, on: pane, zone: zone) else { reset(); return [] }
        self.zone = zone
        let rect: NSRect = switch zone {
        case .center: bounds
        case .edge(.leading): bounds.divided(atDistance: bounds.width / 2, from: .minXEdge).slice
        case .edge(.trailing): bounds.divided(atDistance: bounds.width / 2, from: .maxXEdge).slice
        case .edge(.top): bounds.divided(atDistance: bounds.height / 2, from: .maxYEdge).slice
        case .edge(.bottom): bounds.divided(atDistance: bounds.height / 2, from: .minYEdge).slice
        }
        highlight.frame = rect.insetBy(dx: 4, dy: 4)
        highlight.layer?.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.12).cgColor
        highlight.layer?.borderColor = NSColor.controlAccentColor.withAlphaComponent(0.6).cgColor
        if highlight.superview == nil { addSubview(highlight, positioned: .above, relativeTo: nil) }
        return .move
    }

    override func draggingExited(_ sender: NSDraggingInfo?) { reset() }
    override func draggingEnded(_ sender: NSDraggingInfo) { reset() }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        defer { reset() }
        guard let zone, let model, let url = TabDrop.url(from: sender.draggingPasteboard) else { return false }
        let source = ListDragSource.shared.dragged
        guard model.acceptsDrop(url, from: source, on: pane, zone: zone) else { return false }
        model.drop(url, on: pane, zone: zone, from: source)
        return true
    }

    private func reset() { zone = nil; highlight.removeFromSuperview() }
}
