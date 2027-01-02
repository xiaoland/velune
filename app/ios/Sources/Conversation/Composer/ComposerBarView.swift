import UIKit
import Combine

/// The composer floating under a conversation: the text, the execution
/// settings chip and Send. It follows the composer's draft and state, and a
/// change in either redraws only what it shows.
@MainActor
final class ComposerBarView: UIView, UITextViewDelegate {
    let model: ConversationModel
    private weak var controller: WorkspaceController?
    private let textView = ComposerTextView()
    private lazy var attachments = ComposerAttachments(model: model)
    private let message = UILabel()
    private let ownerDetails = UIButton(type: .system)
    private let recovery = UIButton(type: .system)
    private lazy var notice = UIStackView(arrangedSubviews: [message, ownerDetails, recovery])
    private var status: ComposerStatus?
    private let project = UIButton(type: .system)
    private let sessionStatus = UIButton(type: .system)
    private let more = UIButton(type: .system)
    private lazy var suggestions = ComposerSuggestions(editor: textView, model: model, workspace: controller)
    private let stop = UIButton(type: .system)
    private var compact = false
    private let chip = UIButton(type: .system)
    private let send = UIButton(type: .system)
    private let toolRow = UIStackView()
    private let column = UIStackView()
    private let recipient = UILabel()
    private let recipientCaption = UILabel()
    private let attachmentCaption = UILabel()
    private let leftWing = UIView()
    private let recipientDetails = UIStackView()
    private let wingSpacer = UIView()
    private let rightWing = UIStackView()
    private var leftWidth: NSLayoutConstraint!
    private var rightWidth: NSLayoutConstraint!
    private var wingWidth: CGFloat = 0
    private var measuredTextWidth: CGFloat = 0
    private let toolSpacer = UIView()
    private let leadingSpacer = UIView()
    private let trailingSpacer = UIView()
    private var textHeight: NSLayoutConstraint!
    /// Docked, the bar's height is fixed and the text view takes whatever the
    /// notice and buttons leave. Hugging alone does not decide that, so the
    /// stack used to stretch the notice instead. Above default hugging (250),
    /// below compression resistance (750).
    private lazy var textFill: NSLayoutConstraint = {
        let fill = textView.heightAnchor.constraint(equalToConstant: 10_000)
        fill.priority = .defaultLow + 1
        return fill
    }()
    private var subscriptions = Set<AnyCancellable>()
    private var scheduled = false
    private var lastHeight: CGFloat = 0
    private var recipientName = ""
    private var recipientDescription = ""
    var hasTextFocus: Bool { textView.isFirstResponder }
    var docked = false {
        didSet {
            guard oldValue != docked else { return }
            layer.cornerRadius = docked ? 0 : 22
            layer.borderWidth = docked ? 0 : 1 / traitCollection.displayScale
            backgroundColor = docked ? .systemBackground : .secondarySystemBackground
            textHeight.isActive = !docked
            textFill.isActive = docked
            textView.isScrollEnabled = docked
            lastHeight = 0
            setNeedsLayout()
        }
    }
    var onHeightChange: ((CGFloat) -> Void)?
    init(model: ConversationModel, controller: WorkspaceController) {
        self.model = model
        self.controller = controller
        super.init(frame: .zero)
        if model.isNew { controller.connectProjectCatalog(to: model) }
        build()
        model.objectWillChange.merge(with: controller.objectWillChange).sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: UserDefaults.didChangeNotification)
            .receive(on: DispatchQueue.main).sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        refresh()
    }
    required init?(coder: NSCoder) { fatalError() }

    // MARK: Build

    private func build() {
        backgroundColor = .secondarySystemBackground
        layer.cornerRadius = 22
        layer.cornerCurve = .continuous
        layer.borderWidth = 1 / UIScreen.main.scale
        layer.borderColor = UIColor.separator.cgColor
        if UIDevice.current.userInterfaceIdiom != .pad {
            layer.shadowColor = UIColor.black.cgColor
            layer.shadowOpacity = 0.08
            layer.shadowRadius = 12
            layer.shadowOffset = CGSize(width: 0, height: 2)
        }

        textView.delegate = self
        suggestions.openLocation = { [weak self] in self?.showProjects() }
        suggestions.didInsert = { [weak self] in self?.textViewDidChange($0) }
        textView.font = .preferredFont(forTextStyle: .body)
        textView.adjustsFontForContentSizeCategory = true
        textView.backgroundColor = .clear
        textView.applyComposerTextInsets()
        textView.autocorrectionType = .no
        textView.autocapitalizationType = .none
        textView.smartQuotesType = .no
        textView.smartDashesType = .no
        textView.isScrollEnabled = false
        textView.accessibilityLabel = L10n.text("输入消息")
        textView.placeholder.text = L10n.text("输入消息")
        textView.usesSendPreference = true
        textView.submit = { [weak self] modifiers in self?.submit(modifiers) ?? false }
        textView.composerKeyInputs = { [weak self] in self?.editorKeys() ?? [] }
        textView.composerKey = { [weak self] in self?.editorKey($0) ?? false }
        textView.pasteAttachments = { [weak self] in self?.attachments.pasteImages() ?? false }
        addInteraction(UIDropInteraction(delegate: attachments))
        textView.translatesAutoresizingMaskIntoConstraints = false

        ComposerControlStyle.apply(to: chip)
        chip.configuration?.image = UIImage(systemName: "slider.horizontal.3")
        chip.addAction(UIAction { [weak self] _ in self?.showExecution() }, for: .touchUpInside)
        chip.accessibilityLabel = L10n.text("执行设置")
        chip.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        chip.translatesAutoresizingMaskIntoConstraints = false

        for button in [project, sessionStatus, more, stop, send, recovery] {
            ComposerControlStyle.apply(to: button, prominent: button === send)
        }
        project.accessibilityLabel = L10n.text("项目")
        project.setContentCompressionResistancePriority(.defaultLow + 1, for: .horizontal)
        project.addAction(UIAction { [weak self] _ in self?.showProjects() }, for: .touchUpInside)
        send.addAction(UIAction { [weak self] _ in self?.submitDraft() }, for: .touchUpInside)
        stop.addAction(UIAction { [weak self] _ in
            guard let self, isTarget else { return }
            model.requestStop(from: attachmentPresenter, deferred: deferActions)
        }, for: .touchUpInside)
        sessionStatus.accessibilityLabel = L10n.text("会话状态")
        sessionStatus.addAction(UIAction { [weak self] _ in self?.showStatus() }, for: .touchUpInside)
        more.configuration?.image = UIImage(systemName: "ellipsis")
        more.accessibilityLabel = WorkspaceCommand.retainedInputs.title
        more.addAction(UIAction { [weak self] _ in self?.showDrafts() }, for: .touchUpInside)
        let leadingTools = UIStackView(arrangedSubviews: [attachments.button, project, chip, more, leadingSpacer])
        let trailingTools = UIStackView(arrangedSubviews: [trailingSpacer, sessionStatus, stop, send])
        for group in [leadingTools, trailingTools] {
            group.spacing = 6
            group.alignment = .center
        }
        leadingSpacer.isHidden = true
        trailingSpacer.isHidden = true
        for group in [leadingTools, toolSpacer, trailingTools] { toolRow.addArrangedSubview(group) }
        toolRow.alignment = .center
        toolRow.spacing = 6
        toolRow.setContentHuggingPriority(.required, for: .vertical)

        message.font = .preferredFont(forTextStyle: .footnote)
        message.adjustsFontForContentSizeCategory = true
        message.numberOfLines = 0
        message.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        ownerDetails.configuration = .plain()
        ownerDetails.configuration?.titleLineBreakMode = .byWordWrapping
        ownerDetails.configuration?.image = UIImage(systemName: "info.circle")
        ownerDetails.configuration?.imagePlacement = .trailing
        ownerDetails.configuration?.imagePadding = 4
        ownerDetails.contentHorizontalAlignment = .leading
        ownerDetails.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        ownerDetails.setContentHuggingPriority(.required, for: .vertical)
        ownerDetails.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        ownerDetails.isHidden = true
        ownerDetails.addAction(UIAction { [weak self] _ in self?.showOwnerDetails() }, for: .touchUpInside)
        recovery.addAction(UIAction { [weak self] _ in self?.recover() }, for: .touchUpInside)
        recovery.setContentHuggingPriority(.required, for: .horizontal)
        recovery.setContentCompressionResistancePriority(.required, for: .horizontal)
        message.setContentHuggingPriority(.required, for: .vertical)
        notice.isHidden = true
        notice.alignment = .center
        notice.spacing = 6
        ComposerTextView.alignNoticeWithText(notice)
        installColumns()
    }

    private func installColumns() {
        for label in [recipientCaption, attachmentCaption, recipient] {
            label.font = .preferredFont(forTextStyle: .caption1)
            label.adjustsFontForContentSizeCategory = true
            label.textColor = .secondaryLabel
        }
        recipientCaption.text = L10n.text("发往")
        attachmentCaption.text = L10n.text("附件")
        recipient.lineBreakMode = .byTruncatingMiddle
        column.axis = .vertical
        column.spacing = 4
        for item in [recipient, attachments.strip, notice, textView, toolRow] { column.addArrangedSubview(item) }
        recipient.isHidden = true
        leftWing.isHidden = true
        rightWing.isHidden = true
        rightWing.axis = .vertical
        rightWing.spacing = 4
        rightWing.addArrangedSubview(attachmentCaption)
        rightWing.addArrangedSubview(wingSpacer)
        let left = recipientDetails
        left.addArrangedSubview(recipientCaption)
        left.axis = .vertical
        left.spacing = 4
        left.translatesAutoresizingMaskIntoConstraints = false
        leftWing.addSubview(left)
        NSLayoutConstraint.activate([
            left.leadingAnchor.constraint(equalTo: leftWing.leadingAnchor),
            left.trailingAnchor.constraint(equalTo: leftWing.trailingAnchor),
            left.topAnchor.constraint(equalTo: leftWing.topAnchor)
        ])
        let row = UIStackView(arrangedSubviews: [leftWing, column, rightWing])
        row.spacing = 16
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        leftWidth = leftWing.widthAnchor.constraint(equalToConstant: 0)
        rightWidth = rightWing.widthAnchor.constraint(equalToConstant: 0)
        textHeight = textView.heightAnchor.constraint(equalToConstant: 36)
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: topAnchor, constant: 10),
            row.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 16),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            textHeight,
        ])
    }

    private func layoutWings() {
        let shared = docked && controller?.windowStore.layout.isSplit == true
        let hasAttachments = !attachments.strip.isHidden
        let wing: CGFloat = hasAttachments ? 208 : shared ? 156 : 0
        let width = max(0, bounds.width - 28)
        let next = wing > 0 && width >= 640 + 2 * (wing + 16) ? wing : 0
        let wide = next > 0
        if next != wingWidth {
            let changeArrangement = wide != (wingWidth > 0)
            wingWidth = next
            if changeArrangement {
                leftWidth.isActive = false
                rightWidth.isActive = false
                leftWing.isHidden = !wide
                rightWing.isHidden = !wide
            }
            leftWidth.constant = next
            rightWidth.constant = next
            if changeArrangement {
                leftWidth.isActive = wide
                rightWidth.isActive = wide
                recipient.removeFromSuperview()
                attachments.strip.removeFromSuperview()
                if wide {
                    recipientDetails.addArrangedSubview(recipient)
                    rightWing.insertArrangedSubview(attachments.strip, at: 1)
                } else {
                    column.insertArrangedSubview(attachments.strip, at: 0)
                    column.insertArrangedSubview(recipient, at: 0)
                }
                attachments.strip.setVertical(wide)
            }
        }
        recipientCaption.isHidden = !shared
        recipient.isHidden = !shared
        attachmentCaption.isHidden = !hasAttachments
        let label = wide ? recipientName : recipientDescription
        if recipient.text != label {
            recipient.text = label
        }
        let recipientLines = wide && bounds.height >= 110 ? 3 : 1
        if recipient.numberOfLines != recipientLines { recipient.numberOfLines = recipientLines }
        wingSpacer.isHidden = hasAttachments
    }

    // MARK: State

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.refresh()
        }
    }

    private func refresh() {
        let composer = model.composer
        let title = model.title
        if recipientName != title {
            recipientName = title
            recipientDescription = L10n.text("发往：{value}", title)
            recipient.accessibilityLabel = recipientDescription
        }
        attachments.refresh(connected: disconnectedDeviceStatus == nil)
        setNeedsLayout()
        if textView.text != composer.draft, textView.markedTextRange == nil {
            textView.text = composer.draft
            textView.updatePlaceholder()
        }
        remeasure()
        refreshExecution()
        textView.isEditable = !composer.continuedByParent && !composer.switchingInput
        let browser = controller?.browser(for: model)
        var next = model.composerStatus(in: browser, connection: disconnectedDeviceStatus)
        let actions = queuedActions
        if !actions.isEmpty, next?.failed != true {
            let attention = actions.contains { $0.needsAttention }
            next = ComposerStatus(message: L10n.text("待执行操作（{value}）", actions.count),
                                  recovery: .outbox, failed: attention)
        }
        if next != status {
            status = next
            message.text = next?.message
            message.isHidden = next?.details != nil
            ownerDetails.isHidden = next?.details == nil
            ownerDetails.configuration?.title = next?.message
            ownerDetails.accessibilityLabel = next?.message
            ownerDetails.accessibilityHint = next?.details
            message.textColor = next?.failed == true ? .systemRed : .secondaryLabel
            recovery.configuration?.title = next?.recovery?.title
            recovery.isHidden = next?.recovery == nil
            notice.isHidden = next == nil
        }
        recovery.isEnabled = (!model.busy && model.activeTakeover == nil) || status?.recovery == .reload
        if status?.recovery == .takeover {
            recovery.accessibilityHint = model.activeTakeover == nil ? L10n.text("接管会话") : L10n.text("正在接管…")
        } else { recovery.accessibilityHint = nil }
        refreshActions()
        suggestions.update()
    }

    private func refreshExecution() {
        let summary = ExecutionMenu.summary(model: model, controller: controller)
        let title = compact ? nil : summary
        if chip.configuration?.title != title { chip.configuration?.title = title }
        if chip.accessibilityValue != summary {
            chip.accessibilityValue = summary
            chip.toolTip = summary
        }
    }

    private var lastStatus: (Double?, String?, Bool)?

    @discardableResult private func refreshSessionStatus() -> Bool {
        let showContext = ConversationPreferences.showContextUsage
        let fraction = showContext ? model.composerContextFraction : nil
        let tokens = showContext ? model.snapshot?.usage.contextTokens : nil
        let value = fraction.map { $0.formatted(.percent.precision(.fractionLength(0))) }
            ?? tokens.map { L10n.text("{value} Token", compactTokens(value: $0)) }
        // Only a recorded usage earns the slot; the run phase already shows
        // through the stop button and the transcript.
        sessionStatus.isHidden = value == nil
        let status = value ?? ""
        guard lastStatus?.0 != fraction || lastStatus?.1 != status || lastStatus?.2 != compact else { return value != nil }
        lastStatus = (fraction, status, compact)
        sessionStatus.accessibilityValue = value.map { L10n.text("上下文用量：{value}", $0) }
        sessionStatus.toolTip = sessionStatus.accessibilityValue
        sessionStatus.configuration?.title = compact || status.isEmpty ? nil : status
        let tint: UIColor = (fraction ?? 0) >= 0.9 ? .systemRed : (fraction ?? 0) >= 0.75 ? .systemOrange : .secondaryLabel
        sessionStatus.configuration?.baseForegroundColor = tint
        sessionStatus.configuration?.image = fraction.map { ComposerContextRing.image(fraction: $0, color: tint) }
            ?? UIImage(systemName: "info.circle")
        return value != nil
    }

    private var disconnectedDeviceStatus: String? {
        guard model.peer != "preview", let directory = controller?.windowStore.directory,
              directory.state != nil, !directory.isConnected(model.peer) else { return nil }
        return directory.status(model.peer)
    }

    private var queuedActions: [OutboxItem] {
        controller?.windowStore.directory.state?.outbox.filter {
            $0.peerId == model.peer && $0.conversationId == model.snapshot?.conversation.id
        } ?? []
    }
    private var deferActions: Bool {
        controller?.windowStore.directory.defersActions(for: model) == true
    }

    private func refreshActions() {
        let composer = model.composer
        let showsSessionUsage = refreshSessionStatus()
        let agentExecutable = controller?.browser(for: model)?.harness(model.runtimeID)?.enabled ?? true
        let controls = ComposerControlPresentation.resolve(.init(
            canAttach: attachments.enabled,
            canUseMore: composer.canOfferRetainedInputs,
            hasComposerContent: composer.hasInput,
            hasRetainedDrafts: !composer.retainedInputs.isEmpty,
            showsSessionUsage: showsSessionUsage,
            canStop: model.canStopTurn,
            canSteer: composer.canSteer && !deferActions,
            connected: disconnectedDeviceStatus == nil,
            canDefer: deferActions,
            canSubmit: (deferActions ? composer.deferredMode : composer.primarySubmit) != nil && (agentExecutable || model.snapshot?.actions.inputAccess == .externalQueue)))
        attachments.button.isHidden = !controls.attachments
        project.isHidden = !controls.project
        chip.isHidden = !controls.execution
        more.isHidden = !controls.more
        more.isEnabled = true
        let location = ComposerProjectPicker.location(model, in: controller?.browser(for: model))
        let device = controller?.windowStore.directory.deviceName(model.peer)
        let detail = [device, location.title, location.path].compactMap { $0 }.joined(separator: L10n.text("，"))
        let title = compact ? nil : location.title
        if project.configuration?.title != title || project.accessibilityValue != detail {
            project.configuration?.image = UIImage(systemName: "folder")
            project.configuration?.title = title
            project.accessibilityValue = detail
            project.toolTip = detail
        }
        project.isEnabled = !model.isNew || !model.busy && !composer.discardingDraft
        stop.isHidden = !controls.stop
        stop.isEnabled = true
        send.isHidden = !controls.send
        if send.isEnabled != controls.sendEnabled {
            send.configuration = ComposerControlStyle.configuration(prominent: controls.sendEnabled)
        }
        send.isEnabled = controls.sendEnabled
        let queue = composer.primaryMode == .queue
        let key = ConversationPreferences.commandReturnSends ? "⌘Return" : "Return"
        configure(send, command: .submit, symbol: queue ? "text.badge.plus" : "arrow.up",
                  help: send.isEnabled ? (queue ? L10n.text("加入队列（{value}）", key) : L10n.text("发送（{value}）", key)) : nil)
        configure(stop, command: .stop, symbol: model.canForceEnd ? "xmark.octagon.fill" : "stop.fill", help: model.stopHelp)
        stop.tintColor = model.canForceEnd ? .systemRed : .tintColor
        refreshSendMenu(available: controls.sendMenu)
    }

    private func refreshSendMenu(available: Bool) {
        guard available != (send.menu != nil) else { return }
        guard available else {
            send.menu = nil
            send.accessibilityCustomActions = nil
            send.accessibilityHint = nil
            return
        }
        let insertTitle = L10n.text("插入本轮")
        send.menu = UIMenu(children: [
            UIAction(title: L10n.text("排队，本轮结束后发送"), image: UIImage(systemName: "text.badge.plus")) { [weak self] _ in
                guard let self, model.composer.primarySubmit == .queue else { return }
                submitDraft()
            },
            UIAction(title: insertTitle, image: UIImage(systemName: "arrow.turn.up.left")) { [weak self] _ in
                self?.submitDraft(steer: true)
            },
        ])
        send.showsMenuAsPrimaryAction = false
        send.accessibilityHint = L10n.text("选择发送方式")
        send.accessibilityCustomActions = [
            UIAccessibilityCustomAction(name: insertTitle) { [weak self] _ in
                guard let self, model.composer.canSteer else { return false }
                submitDraft(steer: true)
                return true
            },
        ]
    }

    private func configure(_ button: UIButton, command: WorkspaceCommand, symbol: String, help: String?) {
        let label = command.title(for: model)
        let title = compact && (button !== send || UIDevice.current.userInterfaceIdiom != .pad) ? nil : label
        let image = UIImage(systemName: symbol)
        // Enabling Send replaces its whole configuration, so the icon must be compared too.
        if button.accessibilityLabel != label || button.configuration?.title != title || button.configuration?.image != image {
            var config = button.configuration
            config?.image = image
            config?.title = title
            button.configuration = config
            button.accessibilityLabel = label
        }
        if button.toolTip != help { button.toolTip = help }
    }

    private func focusBoundModel() -> Bool {
        guard let controller else { return false }
        if controller.model !== model, !docked,
           let tab = controller.windowStore.layout.groups.compactMap(\.shown).first(where: {
               controller.windowStore.existingModel($0.target) === model
           }) {
            controller.windowStore.select(tab: tab.id)
        }
        return controller.model === model
    }

    func showExecution() {
        guard chip.window != nil, focusBoundModel(), let controller,
              let presenter = controller.presenter, presenter.presentedViewController == nil else { return }
        let picker = ExecutionPickerViewController(model: model, workspace: controller) { [weak self, weak presenter] in
            guard let self, let presenter else { return }
            ComposerDetails.present(.quota, model: model, from: presenter, anchor: chip)
        }
        picker.popoverPresentationController?.sourceView = chip
        presenter.present(picker, animated: true)
    }

    private func showStatus() {
        if isTarget, let presenter = attachmentPresenter {
            ComposerDetails.present(.status, model: model, from: presenter, anchor: sessionStatus)
        }
    }

    private func showDrafts() {
        if isTarget, let presenter = attachmentPresenter {
            ComposerDetails.present(.drafts, model: model, from: presenter, anchor: more) { [weak controller, peer = model.peer] entry in
                controller?.openComposerDraft(entry, peer: peer)
            }
        }
    }

    private func showProjects() {
        guard project.isEnabled, focusBoundModel(), let controller else { return }
        let picker = ComposerProjectPicker(model: model, controller: controller)
        let navigation = UINavigationController(rootViewController: picker)
        navigation.modalPresentationStyle = .popover
        navigation.preferredContentSize = CGSize(width: 440, height: model.isNew ? 460 : 160)
        navigation.popoverPresentationController?.sourceView = project
        navigation.popoverPresentationController?.sourceRect = project.bounds
        attachmentPresenter?.present(navigation, animated: true)
    }

    private func showOwnerDetails() {
        guard isTarget, let status, let detail = status.details, let presenter = attachmentPresenter,
              presenter.presentedViewController == nil else { return }
        let alert = UIAlertController(title: status.message, message: detail, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("完成"), style: .cancel))
        presenter.present(alert, animated: true)
    }

    private func recover() {
        guard isTarget, recovery.isEnabled else { return }
        switch status?.recovery {
        case .outbox:
            guard let directory = controller?.windowStore.directory else { return }
            let page = OutboxViewController(directory: directory)
            page.navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak page] _ in
                page?.dismiss(animated: true)
            })
            attachmentPresenter?.present(UINavigationController(rootViewController: page), animated: true)
        case .reload: model.requestReload()
        case .sync: Task { [model] in await model.composer.pollComposer() }
        case .chooseAgent: if focusBoundModel() { controller?.perform(.chooseRuntime) }
        case .chooseModel: if focusBoundModel() { controller?.perform(.chooseModel) }
        case .chooseProject: showProjects()
        case .takeover: model.requestTakeover(from: attachmentPresenter)
        case .resume, .cancelHandoff: model.reclaimControl()
        case .retryAttachment(let id): model.composer.retryAttachment(id)
        case .clearDraft: model.composer.draft = ""
        case nil: break
        }
    }

    private func remeasure() {
        guard !docked else { return }
        let width = textView.bounds.width > 0 ? textView.bounds.width : 400
        let fitting = textView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let line = textView.font?.lineHeight ?? 20
        let maximum = line * 8 + 16
        let height = max(36, min(fitting, maximum))
        textView.isScrollEnabled = fitting > maximum
        if textHeight.constant != height { textHeight.constant = height }
    }

    override func layoutSubviews() {
        layoutWings()
        super.layoutSubviews()
        let editorWidth = textView.bounds.width
        let narrow = editorWidth < 500
        if editorWidth > 0, compact != narrow {
            compact = narrow
            // A button configured during its own layout pass keeps the old width.
            DispatchQueue.main.async { [weak self] in
                self?.refreshExecution()
                self?.refreshActions()
            }
        }
        let wraps = editorWidth < 380
        if wraps != (toolRow.axis == .vertical) {
            toolSpacer.isHidden = wraps
            leadingSpacer.isHidden = !wraps
            trailingSpacer.isHidden = !wraps
            toolRow.axis = wraps ? .vertical : .horizontal
            toolRow.alignment = wraps ? .fill : .center
        }
        if measuredTextWidth != editorWidth {
            measuredTextWidth = editorWidth
            remeasure()
        }
        suggestions.position()
        if !docked, abs(bounds.height - lastHeight) > 0.5 {
            lastHeight = bounds.height
            onHeightChange?(bounds.height)
        }
    }

    // MARK: Input

    private var pendingFocus = false
    #if DEBUG
    private var previewSubmission: ((String) -> Void)?
    #endif

    func requestFocus() {
        if window == nil { pendingFocus = true }
        else { textView.becomeFirstResponder() }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { suggestions.hide() }
        if pendingFocus, window != nil {
            pendingFocus = false
            if controller?.model === model { textView.becomeFirstResponder() }
        }
    }

    func textViewDidBeginEditing(_ view: UITextView) {
        _ = focusBoundModel()
        suggestions.update()
    }

    func textViewDidEndEditing(_ view: UITextView) { suggestions.hide() }
    func textViewDidChangeSelection(_ view: UITextView) { suggestions.update() }
    func scrollViewDidScroll(_ scrollView: UIScrollView) { suggestions.position() }

    func textViewDidChange(_ view: UITextView) {
        textView.updatePlaceholder()
        if model.composer.draft != view.text { model.composer.draft = view.text }
        remeasure()
        suggestions.update()
    }

    private func editorKeys() -> [String] {
        if suggestions.visible {
            return suggestions.hasChoice
                ? [UIKeyCommand.inputUpArrow, UIKeyCommand.inputDownArrow, UIKeyCommand.inputEscape, "\t"]
                : [UIKeyCommand.inputEscape]
        }
        guard isTarget, model.snapshot != nil else { return [] }
        return [(InputHistoryDirection.older, UIKeyCommand.inputUpArrow), (.newer, UIKeyCommand.inputDownArrow)].compactMap { direction, key in
            model.canBrowseComposerHistory(direction) ? key : nil
        }
    }

    private func editorKey(_ input: String) -> Bool {
        if suggestions.visible {
            switch input {
            case UIKeyCommand.inputUpArrow: suggestions.move(-1)
            case UIKeyCommand.inputDownArrow: suggestions.move(1)
            case UIKeyCommand.inputEscape: suggestions.dismiss()
            case "\r":
                guard suggestions.hasChoice else { return false }
                suggestions.accept()
            case "\t":
                guard suggestions.hasChoice else { return false }
                suggestions.accept()
            default: return false
            }
            return true
        }
        guard isTarget else { return false }
        switch input {
        case UIKeyCommand.inputUpArrow, UIKeyCommand.inputDownArrow:
            let moved = model.browseComposerHistory(input == UIKeyCommand.inputUpArrow ? .older : .newer)
            if moved { refresh() }
            return moved
        default: return false
        }
    }

    private var isTarget: Bool { !docked || controller?.model === model }

    private func submit(_ modifiers: UIKeyModifierFlags) -> Bool {
        if ConversationPreferences.commandReturnSends {
            if modifiers == [.command, .alternate] { submitDraft(steer: true); return true }
            if modifiers == .command { submitDraft(); return true }
            return false
        }
        submitDraft(steer: modifiers.contains(.command) || modifiers.contains(.alternate))
        return true
    }

    private func submitDraft(steer: Bool = false) {
        guard isTarget, textView.markedTextRange == nil else { return }
        if disconnectedDeviceStatus != nil && !deferActions || steer && deferActions { return }
        if !steer, model.snapshot?.actions.inputAccess != .externalQueue, controller?.browser(for: model)?.harness(model.runtimeID)?.enabled == false { return }
        #if DEBUG
        if let previewSubmission { previewSubmission(model.composer.draft); return }
        #endif
        if steer { model.composer.steer() }
        else { model.composer.send(deferred: deferActions) }
    }
}

#if DEBUG
extension ComposerBarView {
    var acceptanceInput: ComposerTextView { textView }

    func acceptanceSend() -> Bool {
        guard send.isEnabled, !send.isHidden, send.window != nil else { return false }
        send.sendActions(for: .touchUpInside)
        return true
    }

    func acceptanceNoticeAlignment() -> (notice: CGFloat, editor: CGFloat) {
        let oldMessage = message.text
        let oldNoticeHidden = notice.isHidden
        let oldRecoveryHidden = recovery.isHidden
        message.text = L10n.text("另一个客户端正在控制此会话。草稿可继续编辑，暂不能发送。")
        recovery.isHidden = true
        notice.isHidden = false
        setNeedsLayout()
        layoutIfNeeded()
        let aligned = (message.convert(message.bounds, to: self).minX,
                       textView.convert(textView.bounds, to: self).minX + ComposerTextView.textLeadingInset)
        message.text = oldMessage
        notice.isHidden = oldNoticeHidden
        recovery.isHidden = oldRecoveryHidden
        setNeedsLayout()
        layoutIfNeeded()
        return aligned
    }

    func acceptanceCheckReturn() {
        precondition(model.peer == "preview" && textView.becomeFirstResponder())
        let defaults = UserDefaults.standard
        let sendKey = ConversationPreferences.sendKey
        let savedPreference = defaults.object(forKey: sendKey)
        let savedText = textView.text ?? ""
        let savedSelection = textView.selectedRange
        var submitted: [String] = []
        previewSubmission = { submitted.append($0) }
        defer {
            previewSubmission = nil
            defaults.set(savedPreference, forKey: sendKey)
            textView.text = savedText
            textView.selectedRange = savedSelection
            textViewDidChange(textView)
        }

        func put(_ text: String) {
            textView.text = text
            textView.selectedRange = NSRange(location: text.utf16.count, length: 0)
            textViewDidChange(textView)
        }

        for commandReturn in [false, true] {
            defaults.set(commandReturn, forKey: sendKey)
            submitted.removeAll()
            put("@velune")
            precondition(suggestions.visible && suggestions.hasReferenceChoice)
            precondition(textView.handleReturn([]) && textView.text == "/sample/velune " && submitted.isEmpty,
                         "Return must insert the selected project without submitting in either send mode")
            let literal = "Draft /compact"
            put(literal)
            precondition(suggestions.visible && suggestions.hasChoice && !suggestions.hasReferenceChoice)
            precondition(textView.handleReturn([]) && submitted.isEmpty,
                         "Return with the slash menu open must run the selected command, not submit the draft")
            put(literal)
            precondition(suggestions.visible)
            suggestions.dismiss()
            if commandReturn {
                precondition(!textView.handleReturn([]) && submitted.isEmpty)
                precondition(textView.handleReturn(.command))
            } else {
                precondition(textView.handleReturn([]))
            }
            precondition(submitted == [literal], "After Esc the configured send key must submit the literal slash draft once")
        }
    }

    var acceptanceGeometry: (editor: CGRect, recipient: CGRect?, attachments: CGRect?) {
        (textView.convert(textView.bounds, to: self),
         recipient.isHidden ? nil : recipient.convert(recipient.bounds, to: self),
         attachments.strip.isHidden ? nil : attachments.strip.convert(attachments.strip.bounds, to: self))
    }

    var acceptanceReport: [String: Any] {
        ["text": textView.text ?? "", "focused": textView.isFirstResponder,
         "execution": chip.accessibilityValue ?? "", "sessionStatus": sessionStatus.accessibilityValue ?? "",
         "suggestionsVisible": suggestions.visible, "sendTitle": send.accessibilityLabel ?? "",
         "sendEnabled": send.isEnabled, "steerEnabled": send.menu != nil,
         "stopTitle": stop.isHidden ? "" : stop.accessibilityLabel ?? "", "stopEnabled": stop.isEnabled,
         "status": status?.message ?? "", "recovery": status?.recovery?.title ?? "",
         "project": project.isHidden ? "" : project.accessibilityValue ?? "",
         "attachments": model.composer.inputAttachments.count, "imports": model.composer.attachmentImports.count,
         "sendHeight": send.frame.height, "attachmentHeight": attachments.button.frame.height,
         "projectHeight": project.frame.height, "executionHeight": chip.frame.height,
         "statusHeight": sessionStatus.frame.height, "moreHeight": more.frame.height,
         "sendWidth": send.frame.width, "attachmentWidth": attachments.button.frame.width,
         "attachmentVisible": !attachments.button.isHidden, "projectVisible": !project.isHidden,
         "executionVisible": !chip.isHidden, "moreVisible": !more.isHidden,
         "sessionStatusVisible": !sessionStatus.isHidden, "stopVisible": !stop.isHidden,
         "steerVisible": false, "sendVisible": !send.isHidden]
    }
}
#endif
