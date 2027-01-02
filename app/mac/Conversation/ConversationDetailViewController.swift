import AppKit
import Combine
import VeluneBindings

@MainActor final class ConversationDetailViewController: NSViewController {
    let model: ConversationWindowModel
    let tab: ConversationTab
    private var store: ConversationStore { tab.store }
    private let inSheet: Bool
    private let previewEmpty: Bool
    private let transcript: ConversationTranscriptViewController
    private let sheets: ConversationSheetPresenter
    private let accessories = NSStackView()
    private let status = ConversationDetailStatusView()
    private let interactionSlot = ConversationAccessorySlot()
    private let queueSlot = ConversationAccessorySlot()
    private let composerSlot = NSStackView()
    private let parentSlot = ConversationAccessorySlot()
    private var composer: ComposerViewController?
    private weak var composerModel: ComposerModel?
    private var composerHeight: NSLayoutConstraint?
    private var interaction: RuntimeInteractionView?
    private var queue: SendQueueController?
    private weak var queueModel: ComposerModel?
    private var subscriptions = Set<AnyCancellable>()
    private var scheduled = false
    private var bodyState: BodyState?
    private var presentation: Presentation?
    private var loadedID: String?
    private var outlinePresentation: OutlinePresentation?

    init(window: ConversationWindowModel, tab: ConversationTab, previewEmpty: Bool = false, inSheet: Bool = false) {
        model = window
        self.tab = tab
        self.previewEmpty = previewEmpty
        self.inSheet = inSheet
        transcript = ConversationTranscriptViewController(tab: tab, window: window)
        sheets = ConversationSheetPresenter(window: window, tab: tab)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let root = ConversationMountView()
        root.onWindowChanged = { [weak self] window in
            guard let self else { return }
            sheets.attach(to: window)
            schedule()
        }
        addChild(transcript)
        for container in [accessories, composerSlot] {
            container.orientation = .vertical
            container.alignment = .width
            container.spacing = 0
        }
        interactionSlot.isHidden = true
        transcript.view.setContentHuggingPriority(.defaultLow, for: .vertical)
        accessories.addArrangedSubview(status)
        accessories.addArrangedSubview(interactionSlot)
        accessories.addArrangedSubview(queueSlot)
        configureParentRow()
        accessories.addArrangedSubview(parentSlot)
        accessories.addArrangedSubview(composerSlot)
        accessories.alignment = .leading
        composerSlot.widthAnchor.constraint(equalTo: accessories.widthAnchor).isActive = true
        let readingSurface = transcript.view
        readingSurface.translatesAutoresizingMaskIntoConstraints = false
        accessories.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(readingSurface)
        root.addSubview(accessories)
        NSLayoutConstraint.activate([
            readingSurface.topAnchor.constraint(equalTo: root.topAnchor),
            readingSurface.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            readingSurface.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            readingSurface.bottomAnchor.constraint(equalTo: accessories.topAnchor),
            accessories.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            accessories.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            accessories.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        view = root
        for publisher in [store.objectWillChange.eraseToAnyPublisher(), tab.objectWillChange.eraseToAnyPublisher()] {
            publisher.sink { [weak self] _ in self?.schedule() }.store(in: &subscriptions)
        }
        model.toolLayouts.map(\.outlinePresentation).removeDuplicates().dropFirst().sink { [weak self] _ in self?.schedule() }.store(in: &subscriptions)
        store.device.$runtimeInstances.dropFirst().removeDuplicates().sink { [weak self] _ in self?.schedule() }.store(in: &subscriptions)
        model.drafts(for: store.device).changes.sink { [weak self] in
            guard let self, composer != nil || queue != nil else { return }
            let next = model.existingComposer(for: tab)
            if (composer != nil && composerModel !== next) || (!queueSlot.isHidden && queueModel !== next) { schedule() }
        }.store(in: &subscriptions)
        model.toolLayouts.map(\.panesHaveComposer).removeDuplicates().dropFirst().sink { [weak self] _ in
            self?.schedule()
        }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: .veluneAppearanceChanged)
            .sink { [weak self] _ in self?.view.needsLayout = true }.store(in: &subscriptions)
        refresh()
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        interaction?.maximumBodyHeight = min(220, max(64, view.bounds.height * 0.38))
        alignAccessories()
        acknowledgeEmptyHistory()
    }

    private func acknowledgeEmptyHistory() {
        guard case .empty = bodyState, !view.bounds.isEmpty, let read = store.readCandidate, read.messageID == nil else { return }
        store.noteDisplayedRead(read.reference)
    }

    private func alignAccessories() {
        guard view.bounds.width > 0 else { return }
        let input = AppearancePreferences.shared.values.composerColumn(in: view.bounds)
        for slot in [interactionSlot, queueSlot] where !slot.isHidden {
            slot.align(left: input.x, width: input.width)
        }
        guard !status.isHidden || !parentSlot.isHidden else { return }
        // Fixed notices follow the actual text column, including a non-overlay scrollbar.
        let clip = tab.reading.table.scroll?.contentView
        let viewport = clip.map { $0.convert($0.bounds, to: view) } ?? view.bounds
        let column = TranscriptRowLayout.column(for: viewport.width)
        let left = viewport.minX + column.x
        for slot in [status, parentSlot] where !slot.isHidden {
            slot.align(left: left, width: column.width)
        }
    }

    private func schedule() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            scheduled = false
            refresh()
        }
    }

    private func refresh() {
        if loadedID != store.loadedConversationID {
            loadedID = store.loadedConversationID
            tab.outlineCollapsed = false
            tab.forkMessageID = nil
        }
        if outlinePresentation != model.outlinePresentation {
            outlinePresentation = model.outlinePresentation
            tab.outlineCollapsed = false
        }
        let hasQueue = !store.isOpeningConversation && (store.hasQueuedMessages || store.followUp.isCompacting)
        let hasComposer = inSheet || model.tools.panesHaveComposer
        let input = hasComposer || hasQueue ? model.composer(for: tab) : nil
        let next = Presentation(body: proposedBody, hasQueue: hasQueue, hasComposer: hasComposer,
            parent: store.isOpeningConversation ? nil : store.loadedParentConversationID,
            interaction: store.isOpeningConversation ? nil : store.pendingInteractions.first,
            input: input.map(ObjectIdentifier.init))
        if presentation != next {
            presentation = next
            #if VELUNE_DEV_CHECKS
            ShellMotionUpdates.note(.pane)
            #endif
            updateBody(next.body)
            updateInteraction(next.interaction)
            updateQueue(next.hasQueue ? input : nil)
            parentSlot.isHidden = next.parent == nil
            updateComposer(next.hasComposer ? input : nil)
        }
        transcript.setFindAvailable(!store.isOpeningConversation)
        transcript.setWorkStatusHidden(status.update(store: store, showingTranscript: bodyState == .transcript))
        alignAccessories()
        sheets.refresh()
        acknowledgeEmptyHistory()
    }

    private func updateQueue(_ input: ComposerModel?) {
        queueSlot.isHidden = input == nil
        guard let input else { return }
        queueModel = input
        if let queue {
            queue.bindComposer(input)
        } else {
            let queue = SendQueueController(store: store, composer: input,
                prepareContext: tab.showQueuedContextPreparation, edit: { [weak self] in self?.sheets.editQueued($0) })
            addChild(queue)
            queueSlot.display(queue.view)
            self.queue = queue
        }
    }

    private func updateInteraction(_ next: RuntimeInteraction?) {
        guard interaction?.interaction != next else { return }
        interaction?.restoreFocusAfterReply()
        interaction = nil
        if let next {
            let card = RuntimeInteractionView(store: store, tab: tab, interaction: next,
                                              maximumBodyHeight: min(220, max(64, view.bounds.height * 0.38)))
            card.returnFocus = { [weak self] in
                guard let self else { return }
                model.composer(for: tab).focusWhenShown()
            }
            interaction = card
        }
        interactionSlot.display(interaction)
    }

    private func updateComposer(_ input: ComposerModel?) {
        guard let input else {
            composer?.view.removeFromSuperview()
            composer?.removeFromParent()
            composer = nil
            composerModel = nil
            composerHeight = nil
            return
        }
        if let composer {
            if composerModel !== input {
                composerModel = input
                composer.update(model: input)
            }
            return
        }
        let composer = makeConversationComposer(window: model, tab: tab, input: input)
        addChild(composer)
        composerSlot.addArrangedSubview(composer.view)
        let height = composer.view.heightAnchor.constraint(equalToConstant: composer.preferredHeight)
        height.priority = .defaultHigh
        height.isActive = true
        composerHeight = height
        composer.onPreferredHeightChange = { [weak self] height in self?.composerHeight?.constant = height }
        self.composer = composer
        composerModel = input
    }

    private func configureParentRow() {
        let parentRow = NSStackView()
        parentRow.alignment = .centerY
        parentRow.spacing = 8
        parentRow.edgeInsets = NSEdgeInsets(top: 10, left: 0, bottom: 10, right: 0)
        let text = NSTextField(wrappingLabelWithString: L10n.text("这是原生子代理的会话，由启动它的会话继续。"))
        text.textColor = .secondaryLabelColor
        text.setContentHuggingPriority(.defaultLow, for: .horizontal)
        parentRow.addArrangedSubview(text)
        let button = NSButton(title: L10n.text("打开父会话"), target: self, action: #selector(openParent))
        button.setContentCompressionResistancePriority(.required, for: .horizontal)
        parentRow.addArrangedSubview(button)
        parentSlot.display(parentRow)
    }

    @objc private func openParent() {
        guard let parent = store.loadedParentConversationID else { return }
        model.openLinked(parent, from: tab)
    }

    private enum BodyState: Equatable {
        case opening, failure(String, String?, Bool), empty(String, String, Bool), transcript
    }

    private struct Presentation: Equatable {
        let body: BodyState
        let hasQueue: Bool
        let hasComposer: Bool
        let parent: String?
        let interaction: RuntimeInteraction?
        let input: ObjectIdentifier?
    }

    private var proposedBody: BodyState {
        if let failure = store.presentedOpeningProblem {
            return .failure(failure.localizedDetail, failure.operationID, store.canRetryFailedOpening)
        } else if store.isOpeningConversation || store.retriesOpeningQuietly {
            return .opening
        } else if previewEmpty || (store.transcript.rows.isEmpty && store.transcript.previews.isEmpty && store.workStatus == nil && store.olderHistory == nil) {
            let needsSettings = !store.isSideChat && !store.canSend
            return .empty(store.isSideChat ? tab.title : L10n.text("新会话"),
                          needsSettings ? L10n.text("先在设置中配置 AI 提供商、模型与代理。") : L10n.text("输入消息，开始工作。"), needsSettings)
        }
        return .transcript
    }

    private func updateBody(_ state: BodyState) {
        guard bodyState != state else { return }
        bodyState = state
        transcript.setShowingTranscript(state == .transcript)
        let placeholder: NSView?
        switch state {
        case .opening:
            let spinner = NSProgressIndicator()
            spinner.style = .spinning
            spinner.startAnimation(nil)
            let loading = centeredConversationContent([spinner, NSTextField(labelWithString: L10n.text("正在加载会话…"))])
            loading.identifier = .init("conversation-history-loading")
            placeholder = loading
        case .failure(let detail, let operation, let canRetry):
            let message = operation.map { detail + "\n" + L10n.text("诊断编号 {value}", $0) } ?? detail
            let retry: (() -> Void)? = canRetry ? { [weak store] in store?.retryFailedOpening() } : nil
            let failure = ReadFailureView(title: store.isSideChat ? L10n.text("无法打开侧聊") : L10n.text("无法打开会话"),
                                          detail: message, retry: retry)
            placeholder = centeredConversationContent([failure])
        case .empty(let title, let detail, let showSettings):
            let icon = NSImageView(image: VeluneLogoImage.make(size: 48))
            icon.setAccessibilityElement(false)
            let headline = NSTextField(labelWithString: title)
            headline.font = .systemFont(ofSize: 19, weight: .semibold)
            let subtitle = NSTextField(wrappingLabelWithString: detail)
            subtitle.identifier = .init("conversation-empty-detail")
            subtitle.alignment = .center
            subtitle.textColor = .secondaryLabelColor
            var items: [NSView] = [icon, headline, subtitle]
            if showSettings { items.append(NSButton(title: L10n.text("打开设置"), target: self, action: #selector(openSettings))) }
            placeholder = centeredConversationContent(items, decoration: icon)
        case .transcript: placeholder = nil
        }
        transcript.setPlaceholder(placeholder)
    }

    @objc private func openSettings() {
        AuxiliaryWindows.shared.showSettings(tab: store.device.enabledRuntimeInstances.isEmpty ? .runtimes : .providers,
                                             peer: store.device.peerID)
    }
}

@MainActor func centeredConversationContent(_ views: [NSView], decoration: NSView? = nil) -> NSView {
    let container = NSView()
    let content = NSStackView(views: views)
    content.orientation = .vertical
    content.alignment = .centerX
    content.spacing = 8
    content.translatesAutoresizingMaskIntoConstraints = false
    container.addSubview(content)
    if let decoration {
        content.setClippingResistancePriority(.defaultLow, for: .vertical)
        content.setVisibilityPriority(.detachOnlyIfNecessary, for: decoration)
        content.heightAnchor.constraint(lessThanOrEqualTo: container.heightAnchor).isActive = true
    }
    NSLayoutConstraint.activate([
        content.centerXAnchor.constraint(equalTo: container.centerXAnchor),
        content.centerYAnchor.constraint(equalTo: container.centerYAnchor),
        content.widthAnchor.constraint(lessThanOrEqualTo: container.widthAnchor, constant: -32),
    ])
    return container
}

@MainActor final class ConversationMountView: NSView {
    var onWindowChanged: ((NSWindow?) -> Void)?
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        onWindowChanged?(window)
    }
}
