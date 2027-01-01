import UIKit
import Combine
import UniformTypeIdentifiers

@MainActor
final class PaneAreaViewController: UIViewController {
    private let controller: WorkspaceController
    private let grid = PaneGridView()
    private var panes: [UUID: Pane] = [:]
    private var observation: AnyCancellable?
    private var modelObservations: [ObjectIdentifier: AnyCancellable] = [:]
    private var scheduled = false
    private var appeared = false
    private var handledComposerFocus = 0
    private var focused: UUID?
    private var readingRow: String?
    private var attachmentPickerDelegate: ComposerAttachments?
    var windowButtons: PaneTabBarView.WindowButtons?
    var onRender: ((ConversationViewController?, Bool) -> Void)? {
        didSet { if isViewLoaded { refresh() } }
    }

    init(controller: WorkspaceController) {
        self.controller = controller
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() { view = grid }

    override func viewDidLoad() {
        super.viewDidLoad()
        grid.paneView = { [weak self] in self?.panes[$0]?.view }
        grid.onResize = { [weak controller] in controller?.windowStore.resize(at: $0, fractions: $1) }
        observation = controller.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }
        refresh()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        appeared = true
    }

    override func viewWillDisappear(_ animated: Bool) {
        appeared = false
        super.viewWillDisappear(animated)
    }

    override var canBecomeFirstResponder: Bool { true }

    func canPerformReadingCommand(_ command: WorkspaceCommand) -> Bool {
        guard let id = focused, let conversation = panes[id]?.conversation,
              conversation.viewIfLoaded?.window != nil, conversation.model === controller.model,
              conversation.model.openFailure == nil else { return false }
        let model = conversation.model
        switch command {
        case .focusTranscript: return model.snapshot?.transcriptItems.isEmpty == false
        case .attach:
            return model.composer.canEditTarget && !model.composer.continuedByParent && !model.busy &&
                !model.composer.discardingDraft && model.peer != "preview"
        default: return false
        }
    }

    func performReadingCommand(_ command: WorkspaceCommand) {
        guard canPerformReadingCommand(command), let model = controller.model else { return }
        switch command {
        case .focusTranscript:
            if becomeFirstResponder(), readingRow == nil { readingRow = model.scrollRequest?.item }
        case .attach:
            controller.revealComposer()
            let delegate = ComposerAttachments(model: model)
            let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
            picker.allowsMultipleSelection = true
            picker.delegate = delegate
            attachmentPickerDelegate = delegate
            present(picker, animated: true)
        default: break
        }
    }

    override var keyCommands: [UIKeyCommand]? {
        guard isFirstResponder, canPerformReadingCommand(.focusTranscript) else { return super.keyCommands }
        let commands = [
            (UIKeyCommand.inputUpArrow, UIKeyModifierFlags(), #selector(previousReadingRow), L10n.text("上一条转录")),
            (UIKeyCommand.inputDownArrow, UIKeyModifierFlags(), #selector(nextReadingRow), L10n.text("下一条转录")),
            (UIKeyCommand.inputUpArrow, UIKeyModifierFlags.alternate, #selector(previousUserMessage), L10n.text("上一条用户消息")),
            (UIKeyCommand.inputDownArrow, UIKeyModifierFlags.alternate, #selector(nextUserMessage), L10n.text("下一条用户消息")),
        ]
        return commands.map { input, modifiers, action, title in
            UIKeyCommand(title: title, action: action, input: input, modifierFlags: modifiers)
        }
    }

    @objc private func previousReadingRow() { moveReading(-1) }
    @objc private func nextReadingRow() { moveReading(1) }
    @objc private func previousUserMessage() { moveReading(-1, usersOnly: true) }
    @objc private func nextUserMessage() { moveReading(1, usersOnly: true) }

    private func moveReading(_ step: Int, usersOnly: Bool = false) {
        guard isFirstResponder, canPerformReadingCommand(.focusTranscript),
              let model = controller.model, let snapshot = model.snapshot else { return }
        let rows: [TranscriptItem] = snapshot.transcriptItems
        let start = rows.firstIndex { $0.rowID == readingRow } ?? (step < 0 ? rows.count : -1)
        let indices = stride(from: start + step, to: step < 0 ? -1 : rows.count, by: step)
        guard let next = indices.lazy.map({ rows[$0] }).first(where: { item in
            if !usersOnly { return true }
            if case .message(_, let id) = item, let role = model.message(id)?.role { return role == .user || role == .client }
            return false
        }) else { return }
        readingRow = next.rowID
        model.jump(to: next.rowID)
    }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.scheduled = false
            self.refresh()
        }
    }

    private func refresh() {
        let windowStore = controller.windowStore
        let layout = windowStore.layout
        let nextFocus = layout.focusedGroup.id
        if let focused, focused != nextFocus {
            readingRow = nil
            panes[focused]?.body.endEditing(false)
            if isFirstResponder { resignFirstResponder() }
        }
        focused = nextFocus

        let ids = Set(layout.groups.map(\.id))
        for id in Array(panes.keys) where !ids.contains(id) {
            guard let pane = panes.removeValue(forKey: id) else { continue }
            removeConversation(from: pane)
            pane.view.removeFromSuperview()
        }
        for group in layout.groups where panes[group.id] == nil {
            let pane = Pane(controller: controller, id: group.id)
            panes[group.id] = pane
            grid.addSubview(pane.view)
        }
        grid.grid = layout.grid
        if let windowButtons, let first = layout.groups.first, let last = layout.grid.topRightPane {
            windowButtons.place(leading: panes[first.id]?.tabBar, trailing: panes[last]?.tabBar,
                                sidebarVisible: controller.usesDocks && layout.tools.isOpen(.left))
        }

        // Finish removing any old owner before a moved conversation appears in
        // another group and starts its own transcript loop.
        let models = Dictionary(uniqueKeysWithValues: layout.groups.compactMap { group in
            group.shown.map { (group.id, windowStore.model(for: $0.target)) }
        })
        for (id, pane) in panes where pane.conversation?.model !== models[id] { removeConversation(from: pane) }

        let builtIn = controller.panesHaveComposer
        let input = panes[nextFocus]?.conversation?.composer
        let movingFocus = !builtIn && input?.docked == false && input?.hasTextFocus == true
        let canCreate = controller.canPerform(.newTab)
        for group in layout.groups {
            guard let pane = panes[group.id] else { continue }
            if let model = models[group.id], pane.conversation == nil { show(model, in: pane) }
            pane.conversation?.setComposerBuiltIn(builtIn)
            pane.tabBar.render(group, focused: group.id == nextFocus, split: layout.isSplit, canCreate: canCreate)
            pane.renderPlaceholder(model: models[group.id], canCreate: canCreate)
        }

        let focusRequested = handledComposerFocus != controller.composerFocusRequest
        handledComposerFocus = controller.composerFocusRequest
        let conversation = panes[nextFocus]?.conversation
        let visibleConversation = conversation?.model.openFailure == nil ? conversation : nil
        onRender?(visibleConversation, focusRequested || movingFocus)
        if builtIn && focusRequested { visibleConversation?.composer.requestFocus() }
        followTabModels(layout)
    }

    private func followTabModels(_ layout: WorkspaceLayout) {
        let models = layout.groups.flatMap(\.tabs).compactMap { controller.windowStore.existingModel($0.target) }
        let ids = Set(models.map(ObjectIdentifier.init))
        modelObservations = modelObservations.filter { ids.contains($0.key) }
        for model in models {
            let id = ObjectIdentifier(model)
            if modelObservations[id] == nil {
                modelObservations[id] = model.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }
            }
        }
    }

    private func show(_ model: ConversationModel, in pane: Pane) {
        let child = ConversationViewController(model: model, controller: controller)
        addChild(child)
        if appeared { child.beginAppearanceTransition(true, animated: false) }
        pane.body.fill(with: child.view)
        child.didMove(toParent: self)
        if appeared { child.endAppearanceTransition() }
        pane.conversation = child
    }

    private func removeConversation(from pane: Pane) {
        guard let child = pane.conversation else { return }
        if pane === focused.flatMap({ panes[$0] }) {
            readingRow = nil
            if isFirstResponder { resignFirstResponder() }
        }
        child.willMove(toParent: nil)
        if appeared { child.beginAppearanceTransition(false, animated: false) }
        child.view.removeFromSuperview()
        if appeared { child.endAppearanceTransition() }
        child.removeFromParent()
        pane.conversation = nil
    }

    @MainActor
    private final class Pane {
        let view = UIView()
        let tabBar: PaneTabBarView
        let body: PaneBodyView
        var conversation: ConversationViewController?
        private let empty = UIContentUnavailableView(configuration: .empty())
        private let draft = UILabel()
        private enum Placeholder: Equatable {
            case none
            case noTabs(create: Bool, open: Bool)
            case failed(String, canRetry: Bool)
        }
        private var placeholder = Placeholder.none
        private var retrying = false
        private let controller: WorkspaceController
        private let id: UUID

        init(controller: WorkspaceController, id: UUID) {
            self.controller = controller
            self.id = id
            tabBar = PaneTabBarView(controller: controller, groupID: id)
            body = PaneBodyView(controller: controller, groupID: id)
            view.clipsToBounds = true
            let stack = UIStackView(arrangedSubviews: [tabBar, body])
            stack.axis = .vertical
            view.fill(with: stack)
            tabBar.heightAnchor.constraint(equalToConstant: PaneTabBarView.barHeight).isActive = true
            body.fill(with: empty)
            empty.isHidden = true
            draft.text = L10n.text("输入消息，开始工作")
            draft.font = .preferredFont(forTextStyle: .subheadline)
            draft.adjustsFontForContentSizeCategory = true
            draft.textColor = .secondaryLabel
            draft.textAlignment = .center
            draft.numberOfLines = 0
            draft.translatesAutoresizingMaskIntoConstraints = false
            body.addSubview(draft)
            let safe = body.safeAreaLayoutGuide
            NSLayoutConstraint.activate([
                draft.centerYAnchor.constraint(equalTo: safe.centerYAnchor),
                draft.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 16),
                draft.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -16),
            ])
        }

        func renderPlaceholder(model: ConversationModel?, canCreate: Bool) {
            let state: Placeholder
            if let model {
                if let failure = model.openFailure {
                    state = .failed(failure, canRetry: !retrying && controller.windowStore.directory.isConnected(model.peer))
                } else { state = .none }
            } else { state = .noTabs(create: canCreate, open: controller.canPerform(.openConversation)) }
            let showDraft = model?.isNew == true && model?.composer.sending == nil
            draft.isHidden = !showDraft
            if showDraft { body.bringSubviewToFront(draft) }
            if state != .none { body.bringSubviewToFront(empty) }
            conversation?.view.isHidden = model?.openFailure != nil
            guard state != placeholder else { return }
            placeholder = state
            empty.isHidden = state == .none
            var config = UIContentUnavailableConfiguration.empty()
            switch state {
            case .none: return
            case .noTabs(let create, let open):
                config.image = UIImage(systemName: "bubble.left.and.bubble.right")
                config.text = L10n.text("此窗格没有标签页")
                config.button = .filled()
                config.button.title = L10n.text("新建会话")
                config.buttonProperties.isEnabled = create
                config.buttonProperties.primaryAction = UIAction { [weak controller, id] _ in
                    controller?.windowStore.focus(group: id)
                    controller?.newConversation(placement: .current)
                }
                config.secondaryButton = .plain()
                config.secondaryButton.title = L10n.text("打开会话…")
                config.secondaryButtonProperties.isEnabled = open
                config.secondaryButtonProperties.primaryAction = UIAction { [weak controller, id] _ in
                    controller?.windowStore.focus(group: id)
                    controller?.perform(.openConversation)
                }
            case .failed(let failure, let canRetry):
                config.image = UIImage(systemName: "exclamationmark.circle")
                config.text = L10n.text("无法打开会话")
                config.secondaryText = failure
                config.button = .filled()
                config.button.title = L10n.text("重试")
                config.buttonProperties.isEnabled = canRetry
                config.buttonProperties.primaryAction = UIAction { [weak self, weak model] _ in
                    guard let self, let model, !self.retrying else { return }
                    self.retrying = true
                    self.renderPlaceholder(model: model, canCreate: canCreate)
                    Task {
                        await model.open()
                        self.retrying = false
                        self.renderPlaceholder(model: self.conversation?.model, canCreate: canCreate)
                    }
                }
            }
            empty.configuration = config
        }
    }
}

extension ConversationModel {
    var openFailure: String? {
        guard !isNew, snapshot == nil, !loading else { return nil }
        return failure ?? MobileError.missingConversation.localizedDescription
    }
}

private extension PaneLayout {
    // Reading order ends at the bottom right. Window commands stay on the top row.
    var topRightPane: UUID? {
        switch self {
        case .pane(let id): id
        case .split(let split):
            (split.axis == .horizontal ? split.children.last : split.children.first)?.topRightPane
        }
    }
}

@MainActor
private final class PaneBodyView: UIView, UIGestureRecognizerDelegate, UIDropInteractionDelegate {
    private let controller: WorkspaceController
    private let groupID: UUID
    private let highlight = UIView()
    private var zone: PaneDropZone? {
        didSet {
            if oldValue != zone { setNeedsLayout() }
        }
    }

    init(controller: WorkspaceController, groupID: UUID) {
        self.controller = controller
        self.groupID = groupID
        super.init(frame: .zero)
        let tap = UITapGestureRecognizer(target: self, action: #selector(focusPane))
        tap.cancelsTouchesInView = false
        tap.delegate = self
        addGestureRecognizer(tap)
        addInteraction(UIDropInteraction(delegate: self))
        highlight.backgroundColor = tintColor.withAlphaComponent(0.15)
        highlight.layer.cornerRadius = 12
        highlight.isUserInteractionEnabled = false
    }
    required init?(coder: NSCoder) { fatalError() }

    @objc private func focusPane() {
        if controller.windowStore.focusedGroup.id != groupID { controller.windowStore.focus(group: groupID) }
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer,
                           shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer) -> Bool { true }

    func dropInteraction(_ interaction: UIDropInteraction, canHandle session: UIDropSession) -> Bool {
        PaneDrag.accepts(session, in: controller)
    }

    func dropInteraction(_ interaction: UIDropInteraction, sessionDidUpdate session: UIDropSession) -> UIDropProposal {
        let point = session.location(in: self)
        let x = point.x / max(bounds.width, 1)
        let y = point.y / max(bounds.height, 1)
        let edges: [(PaneEdge, CGFloat)] = [(.leading, x), (.trailing, 1 - x), (.top, y), (.bottom, 1 - y)]
        let drag = session.items.first?.localObject as? PaneDrag
        if let nearest = edges.min(by: { $0.1 < $1.1 }), nearest.1 < 0.25,
           controller.windowStore.canSplit(tab: drag?.tab, beside: groupID) {
            zone = .edge(nearest.0)
        } else {
            zone = .center
        }
        return UIDropProposal(operation: drag == nil ? .copy : .move)
    }

    func dropInteraction(_ interaction: UIDropInteraction, sessionDidExit session: UIDropSession) { zone = nil }
    func dropInteraction(_ interaction: UIDropInteraction, sessionDidEnd session: UIDropSession) { zone = nil }

    func dropInteraction(_ interaction: UIDropInteraction, performDrop session: UIDropSession) {
        guard let zone, let item = session.items.first else { return }
        self.zone = nil
        if let drag = item.localObject as? PaneDrag {
            controller.windowStore.drop(tab: drag.tab, on: groupID, zone: zone)
        } else {
            PaneDrag.dropRow(item, in: controller, on: groupID, zone: zone)
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard let zone else { highlight.removeFromSuperview(); return }
        let rect: CGRect
        switch zone {
        case .center: rect = bounds
        case .edge(.leading): rect = bounds.divided(atDistance: bounds.midX, from: .minXEdge).slice
        case .edge(.trailing): rect = bounds.divided(atDistance: bounds.midX, from: .maxXEdge).slice
        case .edge(.top): rect = bounds.divided(atDistance: bounds.midY, from: .minYEdge).slice
        case .edge(.bottom): rect = bounds.divided(atDistance: bounds.midY, from: .maxYEdge).slice
        }
        highlight.frame = rect.insetBy(dx: 6, dy: 6)
        if highlight.superview == nil { addSubview(highlight) }
    }
}

private extension UIView {
    func fill(with child: UIView) {
        child.translatesAutoresizingMaskIntoConstraints = false
        addSubview(child)
        NSLayoutConstraint.activate([
            child.leadingAnchor.constraint(equalTo: leadingAnchor),
            child.trailingAnchor.constraint(equalTo: trailingAnchor),
            child.topAnchor.constraint(equalTo: topAnchor),
            child.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }
}

#if DEBUG
extension PaneAreaViewController {
    var acceptancePaneIDs: [UUID] { grid.grid?.paneIDs ?? [] }
    var acceptanceFocusedID: UUID? { focused }
    var acceptanceConversation: ConversationViewController? { focused.flatMap { panes[$0]?.conversation } }

    var acceptancePresentation: UIViewController? {
        for pane in panes.values {
            if let modal = pane.conversation?.presentedViewController { return modal }
        }
        return nil
    }

    func acceptanceTab(titled title: String, peer: String) -> UUID? {
        let eligible = Set(controller.windowStore.layout.groups.flatMap(\.tabs).filter { $0.target.peer == peer }.map(\.id))
        for id in acceptancePaneIDs {
            if let tab = panes[id]?.tabBar.acceptanceTabs.first(where: { eligible.contains($0.id) && $0.title.contains(title) }) {
                return tab.id
            }
        }
        return nil
    }

    var acceptanceReport: [[String: Any]] {
        acceptancePaneIDs.compactMap { id in
            guard let pane = panes[id] else { return nil }
            let frame = pane.view.frame
            var entry: [String: Any] = [
                "id": id.uuidString, "focused": id == focused,
                "frame": [frame.minX, frame.minY, frame.width, frame.height],
                "tabs": pane.tabBar.acceptanceTabs.map { ["id": $0.id.uuidString, "title": $0.title, "selected": $0.selected] as [String: Any] }
            ]
            entry["conversation"] = pane.conversation?.acceptanceReport
            return entry
        }
    }
}
#endif
