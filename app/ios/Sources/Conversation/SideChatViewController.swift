import Combine
import SwiftUI
import UIKit

@MainActor
final class SideChatPresentation {
    let source: WorkspaceTab
    let chat: SideChatViewController
    let navigation: WorkspacePanelNavigation

    init(source: WorkspaceTab, chat: SideChatViewController) {
        self.source = source
        self.chat = chat
        navigation = WorkspacePanelNavigation(root: chat, detents: [.large()])
    }
}

@MainActor
extension ConversationModel {
    var sideChatChoice: NextTurn? {
        guard let snapshot, sideChatRuntime == snapshot.contextRuntimeId, snapshot.conversation.parentConversationId == nil,
              !snapshot.transcriptOutline.isEmpty, let next = composer.nextTurn,
              next.runtimeId == snapshot.contextRuntimeId, next.canStart else { return nil }
        return next
    }

    func loadSideChatSupport(runtime: String) async {
        guard peer != "preview", !runtime.isEmpty else { return }
        do {
            let supported = try await client.application(peer, operation: .configurationRead) { app in
                let configuration: ConfigurationSnapshot
                switch try app.readIndexedConversationDirectory() {
                case .complete(let snapshot), .partial(let snapshot, _): configuration = snapshot
                case .unknown: configuration = try app.list()
                }
                guard let instance = configuration.runtimeInstances.first(where: { $0.id == runtime && $0.enabled }) else { return false }
                return configuration.runtimeTypes.first { $0.id == instance.typeId }?.canSideChat == true
            }
            if !Task.isCancelled { sideChatRuntime = supported ? runtime : nil }
        } catch where !Task.isCancelled {
            sideChatRuntime = nil
        } catch {}
    }
}

@MainActor
final class SideChatViewController: UIViewController, UITextViewDelegate {
    private let workspace: WorkspaceController
    private let client = RemoteClient()
    private let peer: String
    private let conversation: String
    private let runtime: String
    private let choice: TurnChoice
    private let existingID: String?
    private var appeared = false
    private var activityObservation: AnyCancellable?
    private var model: ConversationModel?
    private let stack = UIStackView()
    private let readingArea = UIView()
    private let prompt = ComposerTextView()
    private let status = UILabel()
    private let actions = UIStackView()
    private var composer: UIView?
    private let send = UIButton(type: .system)
    private let stop = UIButton(type: .system)
    private let review = UIButton(type: .system)
    private let refresh = UIButton(type: .system)
    private var subscription: Task<Void, Never>?
    private var submission: Task<Void, Never>?
    private var modelObservation: AnyCancellable?
    private var observationFailed = false
    private var uncheckedQuestion: (id: String, text: String, work: ProblemWork?)?
    private var openingFailure: String?
    private var scheduled = false
    var close: (() -> Void)?
    var move: (() -> Void)?
    var split = false
    var fitsSplit = false {
        didSet { if fitsSplit != oldValue { updatePlacement() } }
    }
    var ownsInput: Bool { prompt.isFirstResponder }
    func focusInput() {
        if model != nil, HardwareKeyboard.isConnected { prompt.becomeFirstResponder() }
    }

    init(peer: String, parent: String, title: String, runtime: String, choice: TurnChoice, existingID: String?, workspace: WorkspaceController) {
        self.workspace = workspace
        self.peer = peer
        self.conversation = parent
        self.runtime = runtime
        self.choice = choice
        self.existingID = existingID
        super.init(nibName: nil, bundle: nil)
        navigationItem.title = L10n.text("侧聊：{value}", title)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in self?.close?() })
        updatePlacement()

        stack.axis = .vertical
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        status.font = .preferredFont(forTextStyle: .footnote)
        status.adjustsFontForContentSizeCategory = true
        status.numberOfLines = 0
        status.textColor = .secondaryLabel
        status.setContentHuggingPriority(.required, for: .vertical)
        status.setContentCompressionResistancePriority(.required, for: .vertical)
        prompt.font = .preferredFont(forTextStyle: .body)
        prompt.adjustsFontForContentSizeCategory = true
        prompt.accessibilityLabel = L10n.text("侧聊问题")
        prompt.backgroundColor = .clear
        prompt.applyComposerTextInsets()
        prompt.placeholder.text = L10n.text("输入消息")
        prompt.delegate = self
        prompt.usesSendPreference = true
        prompt.submit = { [weak self] modifiers in
            guard modifiers == .command, let self else { return false }
            sendQuestion()
            return true
        }
        prompt.heightAnchor.constraint(equalToConstant: 72).isActive = true
        actions.spacing = 6
        actions.alignment = .center
        let spacer = UIView()
        spacer.setContentHuggingPriority(.fittingSizeLevel, for: .horizontal)
        for (button, symbol, title, action) in [
            (review, "hand.raised", L10n.text("查看请求"), #selector(reviewRequest)),
            (refresh, "arrow.clockwise", L10n.text("重新连接侧聊"), #selector(resubscribe)),
            (stop, "stop.fill", L10n.text("停止"), #selector(stopTurn)),
            (send, "arrow.up", L10n.text("发送"), #selector(sendQuestion)),
        ] {
            ComposerControlStyle.apply(to: button, prominent: button === send)
            button.configuration?.image = UIImage(systemName: symbol)
            button.configuration?.title = title
            button.accessibilityLabel = title
            button.addTarget(self, action: action, for: .touchUpInside)
            if button === stop { actions.addArrangedSubview(spacer) }
            actions.addArrangedSubview(button)
        }
        let input = UIStackView(arrangedSubviews: [prompt, actions])
        input.axis = .vertical
        input.spacing = 6
        input.isLayoutMarginsRelativeArrangement = true
        input.directionalLayoutMargins = .init(top: 8, leading: 12, bottom: 8, trailing: 12)
        input.backgroundColor = .secondarySystemBackground
        input.layer.cornerRadius = 22
        input.layer.cornerCurve = .continuous
        composer = input
        for item in [readingArea, status, input] { stack.addArrangedSubview(item) }
        view.addSubview(stack)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: area.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: area.trailingAnchor, constant: -12),
            stack.topAnchor.constraint(equalTo: area.topAnchor, constant: 8),
            stack.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor, constant: -8),
        ])
        begin()
        render()
    }

    override var keyCommands: [UIKeyCommand]? {
        [UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(closeChat)),
         UIKeyCommand(input: ".", modifierFlags: .command, action: #selector(stopTurn))]
    }

    func updatePlacement() {
        navigationItem.leftBarButtonItem = split || fitsSplit
            ? UIBarButtonItem(title: split ? L10n.text("浮层显示") : L10n.text("拆分显示"), primaryAction: UIAction { [weak self] _ in self?.move?() })
            : nil
    }

    func textViewDidChange(_ textView: UITextView) { render() }

    private func begin() {
        Task { [weak self, client, peer, existingID, runtime, choice, conversation] in
            do {
                let result = try await client.application(peer, operation: existingID == nil ? .conversationWrite : .conversationRead) {
                    if let existingID {
                        return try $0.snapshot(runtimeId: runtime, conversationId: existingID)
                    }
                    return try $0.openSideChat(runtimeId: runtime, conversationId: conversation,
                                               selection: choice.model, effort: choice.effort, permissionMode: choice.permissionMode)
                }
                guard !client.isClosed, let self else { return }
                guard let snapshot = result.snapshot, existingID == nil || snapshot.conversation.id == existingID else {
                    throw MobileError.rejected(L10n.text("侧聊已关闭"))
                }
                install(snapshot)
            } catch {
                guard !client.isClosed else { return }
                client.close()
                self?.openingFailure = conversationFailure(error)
                self?.render()
            }
        }
    }

    private func install(_ snapshot: DeliveredSnapshot) {
        let target = ConversationTarget(snapshot.conversation, peer: peer)
        let model = ConversationModel(client: client, target: target)
        model.merge(snapshot)
        model.loading = false
        self.model = model
        let transcript = TranscriptViewController(model: model, controller: workspace, readOnly: true)
        addChild(transcript)
        let body = transcript.view!
        body.translatesAutoresizingMaskIntoConstraints = false
        readingArea.addSubview(body)
        NSLayoutConstraint.activate([
            body.topAnchor.constraint(equalTo: readingArea.topAnchor),
            body.bottomAnchor.constraint(equalTo: readingArea.bottomAnchor),
            body.leadingAnchor.constraint(equalTo: readingArea.leadingAnchor),
            body.trailingAnchor.constraint(equalTo: readingArea.trailingAnchor),
        ])
        transcript.didMove(toParent: self)
        modelObservation = model.objectWillChange.sink { [weak self] _ in
            guard let self, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.scheduled = false
                self?.render()
            }
        }
        let id = snapshot.conversation.id
        var listed = existingID == id
        activityObservation = workspace.lists.browser(peer)?.$sideChats.sink { [weak self] sides in
            guard let self else { return }
            if sides[conversation]?.sideChatId == id { listed = true }
            else if listed { close?() }
        }
        if appeared { resubscribe(); focusInput() }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        appeared = true
        resubscribe()
        focusInput()
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        appeared = false
        subscription?.cancel()
    }

    @objc private func resubscribe() {
        guard let model else { return }
        observationFailed = false
        model.failure = nil
        subscription?.cancel()
        subscription = Task { [weak self, model, client, peer] in
            var watch = model.watch
            var work = await ProblemStore.shared.begin()
            do {
                if let current = watch {
                    try await client.application(peer, operation: .conversationRead) {
                        try $0.setObservedConversations(conversations: [.init(runtimeId: current.runtimeId, conversationId: current.conversationId)])
                    }
                }
                while !Task.isCancelled, let current = watch {
                    work = await ProblemStore.shared.begin()
                    let notice = try await client.application(peer, operation: .conversationRead) {
                        try $0.awaitChangesWithData(list: nil, composer: nil, conversations: [current], topics: [], waitMs: 2_500)
                    }
                    ProblemStore.shared.recover(key: "side-chat-read", origin: .conversation(model.target), work: work)
                    guard !Task.isCancelled, let self else { return }
                    let change = notice.conversations.first {
                        $0.runtimeId == current.runtimeId && $0.conversationId == current.conversationId && $0.since == current.since
                    }
                    if submission == nil, let change, let repair = model.applyChange(change.update, for: current, observation: change.observation, work: work) {
                        await repair()
                    }
                    watch = model.watch ?? current
                }
            } catch where !Task.isCancelled {
                self?.observationFailed = true
                model.report(error, source: "更新侧聊", work: work, key: "side-chat-read")
            } catch {}
        }
        render()
    }

    private var canSend: Bool {
        submission == nil && model?.snapshot?.actions.canSend == true
            && model?.busy == false && !question.isEmpty
    }
    var canStop: Bool {
        model?.canStopTurn == true
    }
    private var question: String { prompt.text.trimmingCharacters(in: .whitespacesAndNewlines) }

    @objc private func sendQuestion() {
        guard canSend, prompt.markedTextRange == nil, let model, let id = model.snapshot?.conversation.id else { return }
        let turn = ComposedTurn(text: question, effort: choice.effort, permissionMode: choice.permissionMode, attachments: [])
        let choice = self.choice, runtime = self.runtime
        let submissionID = composerSubmissionId(nonce: UUID().uuidString.lowercased())
        model.failure = nil
        submission = Task { [weak self, model, client, peer] in
            var work: ProblemWork?
            var key = "side-chat-submission:" + submissionID
            let origin = AppProblem.Origin.conversation(model.target)
            defer {
                self?.submission = nil
                self?.render()
            }
            do {
                // An earlier question whose outcome never arrived may already have been sent.
                if let earlier = self?.uncheckedQuestion {
                    work = earlier.work
                    key = "side-chat-submission:" + earlier.id
                    let status = try await self?.conclusion(of: earlier.id)
                    if status == .registered || status == .dispatching {
                        throw ContinuationIssue(detail: L10n.text("发送结果待核对；不会自动重发。"))
                    }
                    self?.uncheckedQuestion = nil
                    if status == .accepted {
                        ProblemStore.shared.recover(key: key, origin: origin, work: work)
                        if earlier.text == turn.text {
                            self?.acceptQuestion()
                            return
                        }
                    }
                }
                work = await ProblemStore.shared.begin()
                key = "side-chat-submission:" + submissionID
                do {
                    let result = try await client.application(peer, operation: .send) {
                        try $0.sendSideChat(sideChatId: id, targetRuntimeId: runtime, selection: choice.model,
                                            turn: turn, submissionId: submissionID)
                    }
                    if let snapshot = result.snapshot { model.merge(snapshot) }
                    ProblemStore.shared.recover(key: key, origin: origin, work: work)
                    self?.acceptQuestion()
                } catch where !Task.isCancelled {
                    self?.uncheckedQuestion = (submissionID, turn.text, work)
                    switch try? await self?.conclusion(of: submissionID) {
                    case .accepted:
                        self?.uncheckedQuestion = nil
                        ProblemStore.shared.recover(key: key, origin: origin, work: work)
                        self?.acceptQuestion()
                        self?.resubscribe()
                    case .notSent:
                        self?.uncheckedQuestion = nil
                        throw error
                    case .unknown:
                        self?.uncheckedQuestion = nil
                        throw ContinuationIssue(detail: L10n.text("发送结果未知"))
                    default:
                        throw ContinuationIssue(detail: L10n.text("发送结果待核对；不会自动重发。"))
                    }
                }
            } catch where !Task.isCancelled { model.report(error, source: "发送侧聊问题", work: work, key: key) }
            catch {}
        }
        render()
    }

    private func acceptQuestion() {
        prompt.text = ""
        model?.scrollToLatest()
    }

    /// The core decides whether a question whose reply was lost had been sent.
    private func conclusion(of id: String) async throws -> ComposerSubmissionStatus? {
        try await client.application(peer, operation: .conversationWrite) {
            try $0.manageComposerInputs(operation: .querySubmission(submissionId: id, original: nil))
        }.submission?.status
    }

    @objc func stopTurn() {
        guard canStop else { return }
        model?.stop()
    }

    @objc private func reviewRequest() {
        guard let model, let request = model.requests.first, presentedViewController == nil else { return }
        let sheet = UIHostingController(rootView: ConversationRequestSheet(model: model, request: request) {})
        sheet.modalPresentationStyle = .pageSheet
        present(sheet, animated: true)
    }

    @objc private func closeChat() { close?() }

    private func render() {
        let transcriptShowsFailure = model?.snapshot?.transcriptItems.isEmpty == true
        status.text = openingFailure ?? (transcriptShowsFailure ? nil : (model?.observationFailure ?? model?.failure))
            ?? (model == nil ? L10n.text("正在打开侧聊…") : nil)
        status.isHidden = status.text == nil
        composer?.isHidden = model == nil
        prompt.isEditable = submission == nil
        send.isEnabled = canSend
        prompt.updatePlaceholder()
        stop.isHidden = !canStop
        review.isHidden = model?.requests.isEmpty != false
        refresh.isHidden = !observationFailed
    }

    func end() {
        subscription?.cancel()
        submission?.cancel()
        client.close()
    }

    deinit {
        subscription?.cancel()
        submission?.cancel()
        client.close()
    }
}
