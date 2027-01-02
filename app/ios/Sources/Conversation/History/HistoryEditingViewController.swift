import Combine
import UIKit

@MainActor
final class HistoryEditingPresentation {
    private weak var host: UIViewController?
    private let model: ConversationModel
    private let controller: WorkspaceController
    private var observation: AnyCancellable?
    private var sheet: WorkspacePanelNavigation?
    private var scheduled = false
    private var dismissing = false
    private enum Kind { case edit, fork }
    private var kind: Kind?
    private var branch: ConversationTarget?
    private var recovered = false

    init(host: UIViewController, model: ConversationModel, controller: WorkspaceController) {
        self.host = host
        self.model = model
        self.controller = controller
        observation = model.objectWillChange.sink { [weak self] _ in
            guard let self, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.scheduled = false
                self?.refresh()
            }
        }
    }

    func refresh() {
        guard let host, host.viewIfLoaded?.window != nil, !dismissing else { return }
        if let sheet {
            if kind == .edit, model.editing != nil { return }
            if kind == .fork, model.forkRequest != nil { return }
            dismissing = true
            sheet.dismiss(animated: true) { [weak self] in
                guard let self else { return }
                self.sheet = nil
                kind = nil
                dismissing = false
                if let branch {
                    self.branch = nil
                    controller.windowStore.open(branch, .newTab)
                }
                if recovered {
                    recovered = false
                    if controller.model === model { controller.focusComposer() }
                }
                refresh()
            }
            return
        }
        guard host.presentedViewController == nil else { return }
        if let deletion = model.historyDeletion {
            model.historyDeletion = nil
            let alert = UIAlertController(title: L10n.text("删除这条用户消息？"), message: deletion.detail, preferredStyle: .alert)
            if deletion.only {
                alert.addAction(UIAlertAction(title: L10n.text("仅删除此条"), style: .destructive) { [weak model] _ in
                    model?.deleteHistory(deletion, scope: .messageOnly)
                })
            }
            if deletion.following {
                alert.addAction(UIAlertAction(title: L10n.text("删除此条及之后"), style: .destructive) { [weak model] _ in
                    model?.deleteHistory(deletion, scope: .messageAndFollowing)
                })
            }
            alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
            host.present(alert, animated: true)
            return
        }
        let root: UIViewController
        let next: Kind
        let detents: [UISheetPresentationController.Detent]
        if let edit = model.editing {
            root = HistoryEditingViewController(model: model, edit: edit, workspace: controller, opened: branchAction(),
                                                recovered: { [weak self] in self?.recovered = true })
            next = .edit
            detents = [.large()]
        } else if model.forkRequest != nil {
            root = forkConfirmation()
            next = .fork
            detents = [.medium()]
        } else { return }
        let sheet = WorkspacePanelNavigation(root: root, detents: detents)
        if let editor = root as? HistoryEditingViewController { editor.sheet = sheet }
        sheet.onDismiss = { [weak self] in
            guard let self else { return }
            self.sheet = nil
            self.kind = nil
            if next == .edit { model.editing = nil } else { model.forkRequest = nil }
        }
        self.sheet = sheet
        kind = next
        host.present(sheet, animated: true)
    }

    private func branchAction() -> (ConversationTarget) -> Void {
        { [weak self, weak controller] target in
            if let self, self.sheet != nil {
                self.branch = target
                self.refresh()
            } else {
                controller?.windowStore.open(target, .newTab)
            }
        }
    }

    private func forkConfirmation() -> UIViewController {
        ForkConfirmationViewController(model: model) { [weak self] completion in
            guard let self else { return }
            self.model.confirmFork(opened: self.branchAction()) { issue in
                if issue == nil { self.model.forkRequest = nil }
                completion(issue)
            }
        }
    }
}

@MainActor
private final class ForkConfirmationViewController: UIViewController {
    private let model: ConversationModel
    private let confirm: (@escaping (String?) -> Void) -> Void
    private let detail = UILabel()
    private lazy var cancel = UIBarButtonItem.cancel(UIAction { [weak self] _ in self?.model.forkRequest = nil })
    private lazy var create = UIBarButtonItem(title: L10n.text("创建分叉"), primaryAction: UIAction { [weak self] _ in self?.start() })
    private var pending = false
    private var issue: String?

    init(model: ConversationModel, confirm: @escaping (@escaping (String?) -> Void) -> Void) {
        self.model = model
        self.confirm = confirm
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        navigationItem.title = L10n.text("从此轮分叉新会话")
        navigationItem.leftBarButtonItem = cancel
        navigationItem.rightBarButtonItem = create
        detail.font = .preferredFont(forTextStyle: .body)
        detail.numberOfLines = 0
        detail.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(detail)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            detail.topAnchor.constraint(equalTo: area.topAnchor, constant: 24),
            detail.leadingAnchor.constraint(equalTo: area.leadingAnchor, constant: 24),
            detail.trailingAnchor.constraint(equalTo: area.trailingAnchor, constant: -24),
        ])
        update()
    }

    private func start() {
        guard !pending else { return }
        pending = true
        issue = nil
        update()
        confirm { [weak self] problem in
            guard let self else { return }
            pending = false
            issue = problem
            update()
        }
    }

    private func update() {
        cancel.isEnabled = !pending
        if pending {
            let spinner = UIActivityIndicatorView(style: .medium)
            spinner.startAnimating()
            navigationItem.rightBarButtonItem = UIBarButtonItem(customView: spinner)
        } else {
            create.title = issue == nil ? L10n.text("创建分叉") : L10n.text("重试")
            navigationItem.rightBarButtonItem = create
        }
        let explanation = L10n.text("新会话将包含截至本轮结束的全部内容，原会话保持不变。")
        if pending { detail.text = [explanation, L10n.text("正在创建分叉…")].joined(separator: "\n\n") }
        else if let issue { detail.text = [explanation, issue].joined(separator: "\n\n") }
        else { detail.text = explanation }
    }
}

@MainActor
private final class HistoryEditingViewController: UIViewController, UITextViewDelegate {
    private struct Display: Equatable {
        let canReplace: Bool
        let placement: EditPlacement
        let explanation: String
        let warning: String?
        let failure: String?
        let busy: Bool
        let canSubmit: Bool
        let execution: String
    }
    private let model: ConversationModel
    private let opened: (ConversationTarget) -> Void
    private let recovered: () -> Void
    private let original: HistoryEdit
    private weak var workspace: WorkspaceController?
    private var placement: EditPlacement
    private var choice = TurnChoice(model: nil, effort: nil, permissionMode: nil)
    private var executionInput: NextTurnInput?
    private var requestedRuntime: String?
    private var executionTask: Task<Void, Never>?
    private var catalogTask: Task<Void, Never>?
    private var catalogChanges: AnyCancellable?
    private var catalogFailure: String?
    private var executionFailure: String?
    private let execution = UIButton(type: .system)
    private let editor = UITextView()
    private let picker = UISegmentedControl(items: [L10n.text("在原会话中继续"), L10n.text("在新会话中继续")])
    private let explanation = UILabel()
    private let warning = UILabel()
    private let failure = UILabel()
    private var display: Display?
    private var observation: AnyCancellable?
    private var scheduled = false
    weak var sheet: WorkspacePanelNavigation?
    private lazy var submitButton = UIBarButtonItem(title: L10n.text("发送"), primaryAction: UIAction { [weak self] _ in self?.submit() })

    init(model: ConversationModel, edit: HistoryEdit, workspace: WorkspaceController, opened: @escaping (ConversationTarget) -> Void,
         recovered: @escaping () -> Void) {
        self.model = model
        original = edit
        self.workspace = workspace
        self.opened = opened
        self.recovered = recovered
        placement = edit.inPlace ? .inPlace : .fork
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        catalogChanges = model.composer.catalog.hostChanges.sink { [weak self] _ in self?.readExecutionCatalog(mode: .observe) }
        navigationItem.title = L10n.text("编辑消息")
        navigationItem.leftBarButtonItem = UIBarButtonItem.cancel(UIAction { [weak model] _ in model?.editing = nil })
        let recovery = UIBarButtonItem(image: UIImage(systemName: "ellipsis.circle"), menu: UIMenu(children: [
            UIDeferredMenuElement.uncached { [weak self] complete in complete(self?.recoveryActions() ?? []) },
        ]))
        recovery.accessibilityLabel = L10n.text("取回修改")
        navigationItem.rightBarButtonItems = [submitButton, recovery]
        editor.text = original.text
        editor.font = .preferredFont(forTextStyle: .body)
        editor.adjustsFontForContentSizeCategory = true
        editor.textContainerInset = UIEdgeInsets(top: 12, left: 8, bottom: 12, right: 8)
        editor.layer.cornerRadius = 10
        editor.delegate = self
        editor.accessibilityIdentifier = "historyEditText"
        editor.accessibilityLabel = L10n.text("消息正文")
        picker.accessibilityLabel = L10n.text("继续方式")
        picker.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            placement = picker.selectedSegmentIndex == 0 ? .inPlace : .fork
            refresh()
        }, for: .valueChanged)
        let attachments = UILabel()
        attachments.text = original.attachmentNames.isEmpty ? nil : L10n.text("保留原附件：{value}", original.attachmentNames.joined(separator: L10n.text("、")))
        attachments.isHidden = attachments.text == nil
        for label in [attachments, explanation, warning, failure] {
            label.font = .preferredFont(forTextStyle: .footnote)
            label.adjustsFontForContentSizeCategory = true
            label.numberOfLines = 0
            label.textColor = .secondaryLabel
        }
        warning.textColor = .systemOrange
        failure.textColor = .systemRed
        execution.isPointerInteractionEnabled = true
        execution.showsMenuAsPrimaryAction = true
        execution.contentHorizontalAlignment = .leading
        execution.menu = UIMenu(children: [
            UIDeferredMenuElement.uncached { [weak self] complete in complete(self?.executionOptions() ?? []) },
        ])
        let stack = UIStackView(arrangedSubviews: [warning, editor, attachments, execution, picker, explanation, failure])
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        let scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        scroll.addSubview(stack)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: area.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: area.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 18),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -18),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 16),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -16),
            stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -36),
            editor.heightAnchor.constraint(equalToConstant: 180),
        ])
        observation = model.objectWillChange.sink { [weak self] _ in
            guard let self, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.scheduled = false
                self?.refresh()
            }
        }
        loadExecution()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if !model.submittingEdit { editor.becomeFirstResponder() }
    }

    override var keyCommands: [UIKeyCommand]? {
        [UIKeyCommand(input: "\r", modifierFlags: .command, action: #selector(submit))]
    }

    func textViewDidChange(_ textView: UITextView) { refresh() }

    private func refresh() {
        guard let edit = model.editing else { return }
        let eligibility = model.editability(edit.id)
        let canReplace = eligibility?.inPlace == true
        if !canReplace { placement = .fork }
        var range = edit
        range.followingTurns = eligibility?.followingTurns
        let branch = L10n.text("保留原会话，从此处创建分支并发送")
        let reason = canReplace ? nil : model.snapshot?.followUp.editInPlaceUnavailableReason.map(L10n.diagnostic) ?? edit.inPlaceUnavailable
        let explanation = placement == .inPlace ? range.inPlaceDetail(running: model.isRunning)
            : [branch, reason].compactMap { $0 }.joined(separator: "\n")
        let changed = if eligibility == nil {
            model.failure == nil ? model.snapshot?.followUp.editUnavailableReason.map(L10n.diagnostic)
                ?? L10n.text("暂时无法确认原消息的编辑状态；编辑副本仍保留。") : nil
        }
            else if edit.historyChanged { L10n.text("编辑期间会话历史已更新。请核对继续方式，再次提交。") }
            else { nil as String? }
        let next = Display(canReplace: canReplace, placement: placement, explanation: explanation, warning: changed,
                           failure: model.failure, busy: model.submittingEdit,
                           canSubmit: eligibility != nil && !model.submittingEdit && executionReady && (!editedText.isEmpty || !edit.attachmentNames.isEmpty),
                           execution: executionSummary)
        navigationItem.rightBarButtonItems?.last?.isEnabled = !model.busy && !editedText.isEmpty
        guard display != next else { return }
        display = next
        warning.text = next.warning
        warning.isHidden = next.warning == nil
        failure.text = next.failure
        failure.isHidden = next.failure == nil
        self.explanation.text = next.explanation
        picker.isHidden = !next.canReplace
        picker.isEnabled = !next.busy
        picker.selectedSegmentIndex = next.placement == .inPlace ? 0 : 1
        editor.isEditable = !next.busy
        var configuration = UIButton.Configuration.plain()
        configuration.title = L10n.text("执行设置")
        configuration.subtitle = next.execution
        configuration.image = UIImage(systemName: "slider.horizontal.3")
        configuration.imagePadding = 8
        configuration.titleAlignment = .leading
        execution.configuration = configuration
        execution.isEnabled = !next.busy && (executionFailure != nil || executionInput != nil)
        sheet?.isModalInPresentation = next.busy
        navigationItem.leftBarButtonItem?.isEnabled = !next.busy
        submitButton.title = next.busy ? L10n.text("正在提交…") : next.placement == .inPlace ? L10n.text("替换并发送") : L10n.text("分叉并发送")
        submitButton.isEnabled = next.canSubmit
    }

    @objc private func submit() {
        guard display?.canSubmit == true, editor.markedTextRange == nil else { return }
        model.submitEdit(editedText, placement: placement, execution: nextTurn, opened: opened)
    }

    private var editedText: String { editor.text.trimmingCharacters(in: .whitespacesAndNewlines) }

    private var nextTurn: NextTurn? {
        guard var input = executionInput else { return nil }
        input.kept = choice
        return resolveObservedHistoryTurn(input: input, original: model.snapshot.flatMap { snapshot in
            let id = resolveMessageIdentity(messageId: original.id, confirmations: snapshot.messageIdentityConfirmations)
            return snapshot.transcriptTurns.first { $0.userMessageId == id }?.settings
        }, observation: catalogFailure == nil ? executionObservation : retainRuntimeModelObservation(observation: executionObservation))
    }

    private var executionReady: Bool {
        nextTurn?.canStart == true
    }

    private var executionObservation: RuntimeModelCatalog?

    private func loadExecution(runtime: String? = nil) {
        guard let snapshot = model.snapshot else { return }
        let request = ComposerTargetRequest(runtimeId: snapshot.conversation.runtimeId, conversationId: snapshot.conversation.id)
        let peer = model.peer, client = model.client
        executionTask?.cancel()
        requestedRuntime = runtime
        executionInput = nil
        catalogTask?.cancel()
        executionObservation = nil
        catalogFailure = nil
        executionFailure = nil
        executionTask = Task { [weak self] in
            do {
                var input = try await client.application(peer, operation: .configurationRead) { app in
                    let owner = try runtime.map { _ in try app.composerOwnerId() }
                    let overlay = ComposerTargetChoices(runtimeId: runtime, runtimeOwnerId: owner, choices: [], choiceEdited: runtime != nil)
                    return try app.readComposerTargetBasis(request: request, choices: overlay).input
                }
                guard !Task.isCancelled, let self else { return }
                input.knownEfforts = nil
                choice = TurnChoice()
                executionInput = input
                refresh()
                readExecutionCatalog(mode: .automatic)
            } catch where !Task.isCancelled {
                self?.executionFailure = conversationFailure(error)
                self?.refresh()
            } catch {}
        }
        refresh()
    }

    private func readExecutionCatalog(mode: RuntimeModelReadMode) {
        guard let runtime = executionInput?.runtimeId, let conversation = model.snapshot?.conversation.id else { return }
        catalogTask?.cancel()
        let peer = model.peer, client = model.client
        catalogTask = Task { [weak self] in
            do {
                let result = try await client.application(peer, operation: .configurationRead) { app in
                    try app.runtimeModelObservation(runtimeId: runtime, conversationId: conversation, project: nil, modelId: nil, mode: mode)
                }
                guard !Task.isCancelled, let self, executionInput?.runtimeId == runtime else { return }
                executionObservation = result
                catalogFailure = nil
                refresh()
            } catch where !Task.isCancelled {
                self?.catalogFailure = conversationFailure(error)
                self?.refresh()
            } catch {}
        }
    }

    private var executionSummary: String {
        if let executionFailure { return executionFailure }
        guard let next = nextTurn else { return L10n.text("正在读取执行设置…") }
        let runtime = next.runtimeId
        let name = workspace?.browser(for: model)?.runtimeName(runtime) ?? runtime
        let device = workspace?.windowStore.directory.configuredDeviceName(model.peer)
        let inherited = L10n.text("代理默认")
        let modelName = next.chosenModelUnavailable ? next.unavailableModelLabel : next.modelName ?? inherited
        let effort = next.effectiveEffort ?? inherited
        return ([device, name].compactMap { $0 } + [
            L10n.text("模型：{value}", modelName),
            L10n.text("推理强度：{value}", effort),
            next.chosenPermissionUnavailable ? L10n.text("所选权限模式不可用，请重新选择") : L10n.text("权限模式：{value}", next.permissionMode.map { L10n.text($0.label) } ?? inherited),
        ] + [catalogFailure ?? executionObservation?.caption].compactMap { $0 }).joined(separator: "\n")
    }

    private func executionOptions() -> [UIMenuElement] {
        if executionFailure != nil {
            return [UIAction(title: L10n.text("重试")) { [weak self] _ in
                guard let self else { return }
                loadExecution(runtime: requestedRuntime)
            }]
        }
        guard let next = nextTurn else { return [] }
        let inherited = L10n.text("沿用原轮次设置")
        func options<Value: Equatable>(_ title: String, _ key: WritableKeyPath<TurnChoice, Value?>, _ values: [(String, Value)]) -> UIMenuElement {
            let options = [(inherited, nil as Value?)] + values.map { ($0.0, Optional($0.1)) }
            return UIMenu(title: title, children: options.map { label, value in
                UIAction(title: label, state: choice[keyPath: key] == value ? .on : .off) { [weak self] _ in
                    guard let self else { return }
                    let previousModel = choice.model
                    choice[keyPath: key] = value
                    if choice.model != previousModel { choice.effort = nil }
                    refresh()
                }
            })
        }
        var items: [UIMenuElement] = []
        if catalogFailure != nil || executionObservation?.failure != nil {
            items.append(UIAction(title: L10n.text("重试")) { [weak self] _ in self?.readExecutionCatalog(mode: .refresh) })
        }
        if let agents = workspace?.browser(for: model)?.enabledHarnesses, agents.count > 1 {
            items.append(UIMenu(title: L10n.text("选择代理"), children: agents.map { agent in
                UIAction(title: agent.name, subtitle: agent.environmentDetail, state: agent.id == next.runtimeId ? .on : .off) { [weak self] _ in
                    if agent.id != next.runtimeId { self?.loadExecution(runtime: agent.id) }
                }
            }))
        }
        if !next.models.isEmpty { items.append(options(L10n.text("模型"), \.model, next.models.map { ($0.name, $0.selection) })) }
        if !next.efforts.isEmpty { items.append(options(L10n.text("推理强度"), \.effort, next.efforts.map { ($0, $0) })) }
        if !next.permissionModes.isEmpty || next.chosenPermissionUnavailable {
            items.append(options(L10n.text("权限模式"), \.permissionMode, next.permissionModes.map { (L10n.text($0.label), $0.id) }))
        }
        return items
    }

    private func recoveryActions() -> [UIAction] {
        guard !model.busy, !editedText.isEmpty else { return [] }
        var actions = [UIAction(title: L10n.text("拷贝修改"), image: UIImage(systemName: "doc.on.doc")) { [weak self] _ in
            UIPasteboard.general.string = self?.editedText
        }]
        if !model.composer.hasInput {
            actions.append(UIAction(title: L10n.text("将修改的文字放回输入区"), image: UIImage(systemName: "text.insert")) { [weak self] _ in
                Task { [weak self] in
                    guard let self else { return }
                    await self.model.composer.pollComposer()
                    guard !self.model.composer.hasInput, !self.model.busy, self.model.editing?.id == self.original.id else { return }
                    self.model.composer.carry(self.editedText)
                    self.recovered()
                    self.model.editing = nil
                }
            })
        }
        return actions
    }

    deinit { executionTask?.cancel(); catalogTask?.cancel() }
}
