import SwiftUI
import UIKit
import Combine

/// One conversation: its transcript with the composer floating over the
/// bottom, and the subscriptions that keep it current while it is shown.
@MainActor
final class ConversationViewController: UIViewController {
    let model: ConversationModel
    private let controller: WorkspaceController
    private let transcript: TranscriptViewController
    private let accessories: ConversationAccessories
    let composer: ComposerBarView
    private var builtIn: Bool?
    private var latestPosition: [NSLayoutConstraint] = []
    private var opening: Task<Void, Never>?
    private var legacyReads: Task<Void, Never>?
    private var seenTask: Task<Void, Never>?
    private var seenTarget: SeenTarget?
    private var displayedRead: ConversationReference?
    private var updateScheduled = false
    private struct SeenTarget: Equatable {
        let id: String
        let cursor: TranscriptCursor
        let unread: Bool
        let displayed: ConversationReference?
        let listRevision: Int
    }
    private var modelsKey: ComposerModelCatalog.Target?
    private var modelsTask: Task<Void, Never>?
    private var subscriptions = Set<AnyCancellable>()
    private let latestButton = UIButton(type: .system)
    private let closeOutline = UIButton(type: .system)
    private var historyEditing: HistoryEditingPresentation?
    private let mainLane = UILayoutGuide()
    private var fullWidth: NSLayoutConstraint!
    private var readingBottom: NSLayoutConstraint?
    private var splitConstraints: [NSLayoutConstraint] = []
    private var sidePresentation: SideChatPresentation?
    private var sideChat: SideChatViewController? { sidePresentation?.chat }
    private var sideNavigation: WorkspacePanelNavigation? { sidePresentation?.navigation }
    private var movingSideChat = false

    init(model: ConversationModel, controller: WorkspaceController) {
        self.model = model
        self.controller = controller
        transcript = TranscriptViewController(model: model, controller: controller)
        accessories = ConversationAccessories(model: model, workspace: controller)
        composer = ComposerBarView(model: model, controller: controller)
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        view.addLayoutGuide(mainLane)
        fullWidth = mainLane.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor)
        NSLayoutConstraint.activate([
            mainLane.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor),
            mainLane.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            mainLane.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor),
            fullWidth,
        ])
        addChild(transcript)
        let findBar = TranscriptFindBarView(model: model)
        findBar.updateHighlights = { [weak transcript] matches, selected in
            transcript?.updateFindHighlights(matches, selected: selected)
        }
        closeOutline.setTitle(L10n.text("返回完整转录"), for: .normal)
        closeOutline.isPointerInteractionEnabled = true
        closeOutline.isHidden = true
        closeOutline.addAction(UIAction { [weak model] _ in model?.inlineOutline = false }, for: .touchUpInside)
        let readingArea = UIStackView(arrangedSubviews: [findBar, closeOutline, transcript.view])
        readingArea.axis = .vertical
        readingArea.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(readingArea)
        let initialReadingBottom = readingArea.bottomAnchor.constraint(equalTo: view.bottomAnchor)
        readingBottom = initialReadingBottom
        NSLayoutConstraint.activate([
            readingArea.leadingAnchor.constraint(equalTo: mainLane.leadingAnchor),
            readingArea.trailingAnchor.constraint(equalTo: mainLane.trailingAnchor),
            readingArea.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            initialReadingBottom,
        ])
        transcript.didDisplayRead = { [weak self] reference in
            guard let self, opening != nil, sceneActive, displayedRead != reference else { return }
            displayedRead = reference
            updateReading()
        }
        transcript.didMove(toParent: self)

        addChild(accessories)
        let strip = accessories.view!
        strip.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(strip)
        let fill = strip.widthAnchor.constraint(equalTo: mainLane.widthAnchor, constant: -32)
        fill.priority = .required - 1
        let top = strip.topAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.topAnchor)
        top.priority = .required - 1
        NSLayoutConstraint.activate([
            strip.centerXAnchor.constraint(equalTo: mainLane.centerXAnchor),
            strip.widthAnchor.constraint(lessThanOrEqualToConstant: 920), fill, top,
            strip.heightAnchor.constraint(lessThanOrEqualTo: view.heightAnchor, multiplier: 0.5),
        ])
        readingBottom?.isActive = false
        readingBottom = readingArea.bottomAnchor.constraint(equalTo: strip.topAnchor)
        readingBottom?.isActive = true
        accessories.didMove(toParent: self)
        composer.translatesAutoresizingMaskIntoConstraints = false
        composer.onHeightChange = { [weak self] _ in self?.view.setNeedsLayout() }

        configureLatestButton()
        setComposerBuiltIn(controller.panesHaveComposer)
        historyEditing = HistoryEditingPresentation(host: self, model: model, controller: controller)
        model.$inlineOutline.removeDuplicates().sink { [weak self] visible in
            self?.closeOutline.isHidden = !visible
        }.store(in: &subscriptions)
        model.$awayFromLatest.combineLatest(model.$inlineOutline).sink { [weak self] away, outline in
            self?.latestButton.isHidden = !away || outline
        }.store(in: &subscriptions)
        model.objectWillChange.merge(with: controller.objectWillChange).sink { [weak self] _ in
            guard let self, !updateScheduled else { return }
            updateScheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.updateScheduled = false
                self?.updateReading()
            }
        }.store(in: &subscriptions)
        NotificationCenter.default.addObserver(self, selector: #selector(activationChanged(_:)),
                                               name: UIScene.didActivateNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(activationChanged(_:)),
                                               name: UIScene.willDeactivateNotification, object: nil)
    }

    func setComposerBuiltIn(_ value: Bool) {
        guard builtIn != value else { return }
        builtIn = value
        NSLayoutConstraint.deactivate(latestPosition)
        let editing = composer.hasTextFocus
        composer.removeFromSuperview()
        composer.docked = !value
        if value {
            attachComposer()
            if editing, controller.model === model { composer.requestFocus() }
        }
        latestPosition = [
            accessories.view.bottomAnchor.constraint(equalTo: value ? composer.topAnchor : view.safeAreaLayoutGuide.bottomAnchor,
                                                       constant: -ConversationAccessoriesLayout.verticalSpacing),
            latestButton.trailingAnchor.constraint(equalTo: value ? composer.trailingAnchor : mainLane.trailingAnchor,
                                                    constant: value ? 0 : -12),
            latestButton.bottomAnchor.constraint(equalTo: accessories.view.topAnchor, constant: -8),
        ]
        NSLayoutConstraint.activate(latestPosition)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if let sideChat {
            sideChat.fitsSplit = sideChatFitsSplit
            if sideChat.split, !sideChatFitsSplit, !movingSideChat {
                DispatchQueue.main.async { [weak self] in
                    guard let self, sideChat === self.sideChat, sideChat.split, !sideChatFitsSplit else { return }
                    moveSideChat()
                }
            }
        }
    }

    private func attachComposer() {
        view.addSubview(composer)
        let fill = composer.widthAnchor.constraint(equalTo: mainLane.widthAnchor, constant: -48)
        fill.priority = .defaultHigh
        NSLayoutConstraint.activate([
            composer.centerXAnchor.constraint(equalTo: mainLane.centerXAnchor),
            composer.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor, constant: -12),
            fill,
        ])
    }

    private func configureLatestButton() {
        var configuration = UIButton.Configuration.gray()
        configuration.image = UIImage(systemName: "arrow.down")
        configuration.cornerStyle = .capsule
        latestButton.configuration = configuration
        latestButton.isPointerInteractionEnabled = true
        latestButton.accessibilityLabel = L10n.text("回到最新")
        latestButton.isHidden = true
        latestButton.addAction(UIAction { [weak self] _ in self?.model.scrollToLatest() }, for: .touchUpInside)
        latestButton.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(latestButton)
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        historyEditing?.refresh()
        model.beginVisit()
        startReading()
        if sidePresentation == nil, let origin = controller.linkedOrigin(model),
           let existing = (controller.presenter as? WorkspaceViewController)?.sideChats[origin.tab.id],
           existing.source.target == origin.tab.target {
            mountSideChat(existing)
        }
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        stopReading()
        model.onComposerChange?(model)
    }

    override func willMove(toParent parent: UIViewController?) {
        super.willMove(toParent: parent)
        if parent == nil { unmountSideChat() }
    }

    private var sideChatFitsSplit: Bool { view.safeAreaLayoutGuide.layoutFrame.width >= 720 }
    var sideChatOwnsInput: Bool { sideChat?.ownsInput == true || sideNavigation?.presentingViewController != nil }
    var canStopSideChat: Bool { sideChat?.canStop == true }
    func stopSideChat() { sideChat?.stopTurn() }
    var canOpenSideChat: Bool {
        guard viewIfLoaded?.window != nil else { return false }
        return sideChat != nil
            || controller.windowStore.directory.isConnected(model.peer) && (ongoingSideChat != nil || model.sideChatChoice != nil)
    }
    /// The side chat this conversation already has. Continuing it needs only its
    /// own runtime and choice, not what the parent needs to start a new one.
    private var ongoingSideChat: SideChatActivity? {
        guard let id = model.snapshot?.conversation.id else { return nil }
        return controller.browser(for: model)?.sideChats[id]
    }

    func openSideChat() {
        if let sideChat { sideChat.focusInput(); return }
        guard canOpenSideChat, presentedViewController == nil, let origin = controller.linkedOrigin(model),
              let window = controller.presenter as? WorkspaceViewController,
              let id = model.snapshot?.conversation.id else { return }
        let chat: SideChatViewController
        if let existing = ongoingSideChat {
            chat = SideChatViewController(peer: model.peer, parent: id, title: model.title, runtime: existing.runtimeId,
                                          choice: existing.choice, existingID: existing.sideChatId, workspace: controller)
        } else {
            guard let choice = model.sideChatChoice else { return }
            chat = SideChatViewController(peer: model.peer, parent: id, title: model.title, runtime: choice.runtimeId,
                                          choice: TurnChoice(model: choice.model, effort: choice.effectiveEffort,
                                                             permissionMode: choice.permissionMode?.id),
                                          existingID: nil, workspace: controller)
        }
        let presentation = SideChatPresentation(source: origin.tab, chat: chat)
        window.sideChats[origin.tab.id] = presentation
        mountSideChat(presentation)
    }

    private func mountSideChat(_ presentation: SideChatPresentation) {
        let chat = presentation.chat, navigation = presentation.navigation
        sidePresentation = presentation
        chat.close = { [weak self] in self?.closeSideChat() }
        chat.move = { [weak self] in self?.moveSideChat() }
        chat.fitsSplit = sideChatFitsSplit
        navigation.onDismiss = { [weak self] in self?.closeSideChat() }
        chat.split = chat.split && chat.fitsSplit
        chat.updatePlacement()
        if chat.split { attachSideChat(navigation) }
        else { present(navigation, animated: true, completion: chat.focusInput) }
    }

    private func moveSideChat() {
        guard let sideChat, let navigation = sideNavigation, !movingSideChat else { return }
        if sideChat.split {
            detachSideChat(navigation)
            sideChat.split = false
            sideChat.updatePlacement()
            if view.window != nil { present(navigation, animated: true) }
        } else if sideChatFitsSplit {
            movingSideChat = true
            navigation.dismiss(animated: true) { [weak self, weak navigation] in
                guard let self else { return }
                movingSideChat = false
                guard let navigation, navigation === sideNavigation else { return }
                sideChat.split = true
                sideChat.updatePlacement()
                attachSideChat(navigation)
            }
        }
    }

    private func attachSideChat(_ navigation: WorkspacePanelNavigation) {
        addChild(navigation)
        let content = navigation.view!
        content.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(content)
        let area = view.safeAreaLayoutGuide
        splitConstraints = [
            content.leadingAnchor.constraint(equalTo: mainLane.trailingAnchor, constant: 1),
            content.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            content.widthAnchor.constraint(equalTo: area.widthAnchor, multiplier: 0.44),
            content.topAnchor.constraint(equalTo: area.topAnchor),
            content.bottomAnchor.constraint(equalTo: area.bottomAnchor),
        ]
        fullWidth.isActive = false
        NSLayoutConstraint.activate(splitConstraints)
        navigation.didMove(toParent: self)
        sideChat?.focusInput()
    }

    private func detachSideChat(_ navigation: WorkspacePanelNavigation) {
        navigation.willMove(toParent: nil)
        NSLayoutConstraint.deactivate(splitConstraints)
        splitConstraints.removeAll()
        navigation.view.removeFromSuperview()
        navigation.removeFromParent()
        fullWidth.isActive = true
    }

    private func closeSideChat() {
        guard let sidePresentation else { return }
        sidePresentation.chat.end()
        (controller.presenter as? WorkspaceViewController)?.sideChats[sidePresentation.source.id] = nil
        unmountSideChat()
    }

    private func unmountSideChat() {
        guard let navigation = sideNavigation else { return }
        sidePresentation = nil
        navigation.onDismiss = nil
        if navigation.parent === self { detachSideChat(navigation) }
        else if navigation.presentingViewController != nil { navigation.dismiss(animated: true) }
    }

    @objc private func activationChanged(_ notification: Notification) {
        guard let scene = viewIfLoaded?.window?.windowScene, notification.object as? UIWindowScene === scene else { return }
        if notification.name == UIScene.didActivateNotification { startReading() }
        else { stopReading() }
    }

    private var sceneActive: Bool { view.window?.windowScene?.activationState == .foregroundActive }

    private func startReading() {
        guard sceneActive, opening == nil else { return }
        model.resumeReading()
        opening = Task { [model] in
            if model.loading { await model.open() }
        }
        transcript.reportDisplayedRead()
        updateReading()
    }

    private func stopReading() {
        opening?.cancel()
        opening = nil
        legacyReads?.cancel()
        legacyReads = nil
        seenTask?.cancel()
        seenTask = nil
        seenTarget = nil
        displayedRead = nil
    }

    private func updateReading() {
        guard opening != nil, sceneActive else { return }
        accessories.refresh()
        loadModelsIfNeeded()
        if controller.usesLegacyReads(model.peer) {
            if legacyReads == nil {
                legacyReads = Task { [model] in
                    while !Task.isCancelled {
                        do { try await Task.sleep(for: .milliseconds(model.snapshot?.runState == .running ? 800 : 3_000)) }
                        catch { return }
                        await model.poll()
                    }
                }
            }
        } else {
            legacyReads?.cancel()
            legacyReads = nil
        }
        guard let snapshot = model.snapshot, let browser = controller.browser(for: model) else { return }
        let id = snapshot.conversation.id
        let listed = browser.listed(id)
        let readReceiptListRevision = browser.listRowsRevision &+ browser.searchRowsRevision
        let target = SeenTarget(id: id, cursor: snapshot.cursor, unread: listed?.unread == true,
                                displayed: displayedRead, listRevision: readReceiptListRevision)
        guard target != seenTarget, seenTask == nil else { return }
        seenTarget = target
        seenTask = Task { [weak self, model] in
            let page = await model.markSeen(listed: listed, displayed: target.displayed, listRevision: target.listRevision)
            guard !Task.isCancelled, let self else { return }
            if let page { browser.apply(page) }
            seenTask = nil
            updateReading()
        }
    }

    private func loadModelsIfNeeded() {
        let key = model.loading && !model.isNew ? nil : model.composer.catalogTarget
        guard key != modelsKey else { return }
        modelsKey = key
        modelsTask?.cancel()
        guard let key, !model.loading || model.isNew else { return }
        modelsTask = Task { [model] in
            await model.composer.loadModels()
            if !Task.isCancelled {
                await model.loadSideChatSupport(runtime: model.snapshot?.contextRuntimeId ?? key.runtime)
            }
        }
    }

    deinit {
        opening?.cancel()
        seenTask?.cancel()
        legacyReads?.cancel()
        modelsTask?.cancel()
    }
}

#if DEBUG
extension ConversationViewController {
    var acceptanceComposer: ComposerBarView? { composer.window == nil ? nil : composer }
    var acceptanceTranscript: TranscriptViewController { transcript }

    var acceptanceReport: [String: Any] {
        var report: [String: Any] = ["peer": model.peer, "title": model.title, "transcript": transcript.acceptanceReport]
        report["composer"] = builtIn == true ? composer.acceptanceReport : nil
        report["pendingRequests"] = model.requests.count
        report["requestFocused"] = accessories.isFirstResponder
        return report
    }
}
#endif
