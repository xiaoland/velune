import AppKit
import Combine

@MainActor final class SharedComposerController: NSViewController {
    private let model: ConversationWindowModel
    private let fillsHeight: Bool
    private let heightChanged: ((CGFloat) -> Void)?
    private let stack = NSStackView()
    private let notice = NSTextField(wrappingLabelWithString: L10n.text("这是原生子代理的会话，由启动它的会话继续。"))
    private let empty = centeredConversationContent([NSTextField(labelWithString: L10n.text("选择会话以输入"))])
    private weak var tab: ConversationTab?
    private weak var input: ComposerModel?
    private var composer: ComposerViewController?
    private var composerHeight: NSLayoutConstraint?
    private var changes = Set<AnyCancellable>()
    private var storeChanges: AnyCancellable?
    private var pending = false

    init(window: ConversationWindowModel, fillsHeight: Bool, heightChanged: ((CGFloat) -> Void)?) {
        model = window
        self.fillsHeight = fillsHeight
        self.heightChanged = heightChanged
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        notice.textColor = .secondaryLabelColor
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 0
        if fillsHeight {
            stack.distribution = .fill
            notice.setContentHuggingPriority(.required, for: .vertical)
        }
        stack.addArrangedSubview(notice)
        stack.addArrangedSubview(empty)
        ToolUI.width(empty, in: stack)
        let root = ConversationMountView()
        root.onWindowChanged = { [weak self] _ in self?.schedule() }
        root.fill(with: stack)
        view = root
        model.objectWillChange.sink { [weak self] in self?.schedule() }.store(in: &changes)
        model.toolLayouts.map { $0[.composer].place }.removeDuplicates().dropFirst()
            .sink { [weak self] _ in self?.schedule() }.store(in: &changes)
        refresh()
    }

    private func schedule() {
        guard !pending else { return }
        pending = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            pending = false
            refresh()
        }
    }

    private func refresh() {
        let selected = model.hasConversationFocus ? model.focused : nil
        let changedTab = tab !== selected
        if changedTab {
            tab = selected
            storeChanges = selected?.store.objectWillChange.sink { [weak self] in self?.schedule() }
        }
        empty.isHidden = selected != nil
        notice.isHidden = selected?.store.loadedParentConversationID == nil || selected?.store.pendingConversationID != nil
        guard let selected else {
            composer?.view.removeFromSuperview()
            composer?.removeFromParent()
            composer = nil
            composerHeight = nil
            input = nil
            return
        }
        let nextInput = model.composer(for: selected)
        let recipient = model.composerOwner(for: selected) == .shared && (model.isSplit || model.focusedEditor.id != selected.id)
            ? selected.store.selectedConversationTitle ?? L10n.text("新会话") : nil
        if let composer {
            if changedTab || input !== nextInput || lastRecipient != recipient {
                composer.update(store: selected.store, model: nextInput, recipient: recipient, inputTab: selected)
            }
        } else {
            let composer = ComposerViewController(store: selected.store, model: nextInput, layout: model,
                send: { [weak self] in self?.context?.send() },
                steer: { [weak self] in self?.context?.steer() },
                submission: { [weak self] in self?.context?.submission() ?? .blocked },
                resume: { [weak self] in self?.context?.resume() },
                fillsHeight: fillsHeight, recipient: recipient, inputTab: selected, followsWorkspaceFocus: true)
            addChild(composer)
            stack.addArrangedSubview(composer.view)
            ToolUI.width(composer.view, in: stack)
            if fillsHeight {
                composer.view.setContentHuggingPriority(.defaultLow, for: .vertical)
            } else {
                let height = composer.view.heightAnchor.constraint(equalToConstant: composer.preferredHeight)
                height.priority = .defaultHigh
                height.isActive = true
                composerHeight = height
            }
            composer.onPreferredHeightChange = { [weak self] height in self?.report(height) }
            self.composer = composer
        }
        input = nextInput
        lastRecipient = recipient
        if let height = composer?.preferredHeight { report(height) }
    }

    private var context: ComposerContext? { tab.map { model.composerContext(for: $0) } }
    private var lastRecipient: String?
    private var reportedHeight: CGFloat?

    private func report(_ height: CGFloat) {
        composerHeight?.constant = height
        let fullHeight = height + (notice.isHidden ? 0 : notice.fittingSize.height)
        guard reportedHeight != fullHeight else { return }
        reportedHeight = fullHeight
        DispatchQueue.main.async { [weak self] in
            guard let self, reportedHeight == fullHeight else { return }
            heightChanged?(fullHeight)
        }
    }
}

@MainActor func makeConversationComposer(window: ConversationWindowModel, tab: ConversationTab, input: ComposerModel,
                                         fillsHeight: Bool = false, recipient: String? = nil) -> ComposerViewController {
    ComposerViewController(store: tab.store, model: input, layout: window,
        send: { [weak window, weak tab] in if let tab { window?.composerContext(for: tab).send() } },
        steer: { [weak window, weak tab] in if let tab { window?.composerContext(for: tab).steer() } },
        submission: { [weak window, weak tab] in
            guard let window, let tab else { return .blocked }
            return window.composerContext(for: tab).submission()
        },
        resume: { [weak window, weak tab] in if let tab { window?.composerContext(for: tab).resume() } },
        fillsHeight: fillsHeight, recipient: recipient, inputTab: tab)
}
