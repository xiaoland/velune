import AppKit
import Combine
import VeluneBindings

@MainActor final class RuntimeInteractionView: NSView {
    private let store: ConversationStore
    private weak var tab: ConversationTab?
    let interaction: RuntimeInteraction
    private let conversationID: String?
    private let draft: RuntimeInteractionDraft
    private let questions: [InteractionQuestion]
    private let options: [InteractionOption]
    private var digitShortcuts: Bool {
        if case .approval(_, _, _, let mode) = interaction.kind { return mode == .standard }
        return true
    }
    private let isAsync: Bool
    private let heading: NSTextField
    private let counter = NSTextField(labelWithString: "")
    private let hint = NSTextField(labelWithString: "")
    private let failure = NSTextField(wrappingLabelWithString: "")
    private let scroll = NSScrollView()
    private let body = NSStackView()
    private let answers = NSStackView()
    private let spinner = NSProgressIndicator()
    private var bodyHeight: NSLayoutConstraint?
    private var pageFields: RuntimeQuestionFields?
    private var renderedPage: Int?
    private var renderedReadOnly: Bool?
    private var watching = Set<AnyCancellable>()
    private var updateScheduled = false
    private var replyFromCard = false
    private var currentQuestionID: String?
    var returnFocus: (() -> Void)?
    var maximumBodyHeight: CGFloat {
        didSet { if maximumBodyHeight != oldValue { updateBodyHeight() } }
    }

    private lazy var cancel = ConversationActionButton(isAsync ? L10n.text("忽略") : L10n.text("取消请求")) { [weak self] in self?.reply(.cancel) }
    private lazy var previous = ConversationActionButton("‹") { [weak self] in self?.movePage(by: -1) }
    private lazy var next = ConversationActionButton(L10n.text("下一题")) { [weak self] in self?.movePage(by: 1) }
    private lazy var submitButton = ConversationActionButton(L10n.text("提交回答")) { [weak self] in self?.submit() }
    private let readOnlyHint = NSTextField(wrappingLabelWithString: "")
    private var optionButtons: [NSButton] = []

    init(store: ConversationStore, tab: ConversationTab, interaction: RuntimeInteraction, maximumBodyHeight: CGFloat = 220) {
        self.store = store
        self.tab = tab
        self.interaction = interaction
        self.maximumBodyHeight = maximumBodyHeight
        conversationID = store.loadedConversationID
        draft = store.interactionDraft(for: interaction)
        let title: String
        switch interaction.kind {
        case .approval(let label, _, let choices, _):
            title = L10n.diagnostic(label); questions = []; options = choices; isAsync = false
        case .userInput(let items):
            title = L10n.text("需要你的回答"); questions = items; options = []; isAsync = false
        case .asyncUserInput(let items, _):
            title = L10n.text("代理提问"); questions = items; options = []; isAsync = true
        }
        heading = NSTextField(wrappingLabelWithString: title)
        super.init(frame: .zero)
        setAccessibilityRole(.group)
        setAccessibilityLabel(L10n.text("代理请求"))
        setAccessibilityIdentifier("runtime-interaction")
        currentQuestionID = questions.indices.contains(page) ? questions[page].id : nil
        build()
        update()
        store.objectWillChange.sink { [weak self] in self?.scheduleUpdate() }.store(in: &watching)
        draft.objectWillChange.sink { [weak self] in self?.scheduleUpdate() }.store(in: &watching)
        tab.$interactionFocusRequested.sink { [weak self] requested in
            if requested != nil { self?.scheduleFocusRequest() }
        }.store(in: &watching)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var acceptsFirstResponder: Bool { !readOnly }
    override func becomeFirstResponder() -> Bool { needsDisplay = true; return super.becomeFirstResponder() }
    override func resignFirstResponder() -> Bool { needsDisplay = true; return super.resignFirstResponder() }

    override func draw(_ dirtyRect: NSRect) {
        let frame = NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 8, yRadius: 8)
        NSColor.controlBackgroundColor.setFill()
        frame.fill()
        if window?.firstResponder === self {
            NSColor.keyboardFocusIndicatorColor.setStroke()
            frame.lineWidth = 2
            frame.stroke()
        }
    }

    override func layout() {
        if !optionButtons.isEmpty {
            let needed = optionButtons.reduce(cancel.intrinsicContentSize.width + 52) { $0 + $1.intrinsicContentSize.width + 8 }
            let orientation: NSUserInterfaceLayoutOrientation = bounds.width < needed ? .vertical : .horizontal
            if answers.orientation != orientation {
                answers.orientation = orientation
                answers.alignment = orientation == .vertical ? .trailing : .centerY
            }
        }
        super.layout()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil { scheduleFocusRequest() } else { restoreFocusAfterReply() }
    }

    func restoreFocusAfterReply() {
        guard replyFromCard, conversationID == store.loadedConversationID,
              !store.pendingInteractions.contains(where: { $0.id == interaction.id }) else { return }
        replyFromCard = false
        guard let window, window.firstResponder === window || ownsFocus else { return }
        if let returnFocus { returnFocus() } else { tab?.composer.focusWhenShown() }
    }

    private var page: Int { min(max(0, draft.page), max(0, questions.count - 1)) }
    private var readOnly: Bool {
        store.interactionAccess(interaction.id)?.answerInParent == true
    }
    private var progress: RuntimeInteractionDraft.Progress { draft.progress(for: questions) }

    private func build() {
        let appearance = AppearancePreferences.shared.values
        let isApproval: Bool
        if case .approval = interaction.kind { isApproval = true } else { isApproval = false }
        heading.font = appearance.uiFont(size: isApproval ? 14 : 12, weight: isApproval ? .semibold : .regular)
        heading.textColor = isApproval ? .labelColor : .secondaryLabelColor
        for label in [counter, hint] {
            label.font = appearance.uiFont(size: 12, digits: label === counter)
            label.textColor = .secondaryLabelColor
            label.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        readOnlyHint.font = appearance.uiFont(size: 12)
        readOnlyHint.textColor = .secondaryLabelColor
        let header = NSStackView()
        header.spacing = 8
        if isApproval {
            let icon = NSImageView()
            icon.image = NSImage(systemSymbolName: "hand.raised", accessibilityDescription: nil)
            icon.contentTintColor = .secondaryLabelColor
            header.addArrangedSubview(icon)
        }
        for item in [heading, counter, NSView(), hint] { header.addArrangedSubview(item) }
        header.addGestureRecognizer(NSClickGestureRecognizer(target: self, action: #selector(takeKeyboard)))
        configureBody()
        failure.font = appearance.uiFont(size: 12)
        failure.textColor = .systemRed
        failure.maximumNumberOfLines = 3
        failure.isSelectable = true
        let footer = configureActions()
        var sections: [NSView] = [header]
        if let source = interaction.source, source.subAgent {
            let origin = NSTextField(wrappingLabelWithString: source.conversationId)
            origin.font = appearance.uiFont(size: 12)
            origin.textColor = .secondaryLabelColor
            origin.lineBreakMode = .byCharWrapping
            origin.isSelectable = true
            sections.append(origin)
        }
        sections += [scroll, failure, readOnlyHint, footer]
        let rows = NSStackView(views: sections)
        rows.orientation = .vertical
        rows.alignment = .leading
        rows.spacing = 8
        rows.translatesAutoresizingMaskIntoConstraints = false
        addSubview(rows)
        let inset: CGFloat = 14
        NSLayoutConstraint.activate([
            rows.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
            rows.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset),
            rows.topAnchor.constraint(equalTo: topAnchor, constant: 10),
            rows.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10)
        ] + sections.map { $0.widthAnchor.constraint(equalTo: rows.widthAnchor) })
    }

    private func configureBody() {
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.setAccessibilityIdentifier("interaction-form")
        let document = RuntimeQuestionDocument()
        document.translatesAutoresizingMaskIntoConstraints = false
        body.orientation = .vertical
        body.alignment = .leading
        body.spacing = 8
        body.edgeInsets = NSEdgeInsets(top: 4, left: 2, bottom: 4, right: 8)
        body.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = document
        document.addSubview(body)
        NSLayoutConstraint.activate([
            document.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            document.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            body.leadingAnchor.constraint(equalTo: document.leadingAnchor),
            body.trailingAnchor.constraint(equalTo: document.trailingAnchor),
            body.topAnchor.constraint(equalTo: document.topAnchor),
            body.bottomAnchor.constraint(equalTo: document.bottomAnchor)
        ])
        // The form is as tall as its content and scrolls past the cap. Below window-resize priority,
        // so a long form never grows the window.
        let fitting = scroll.heightAnchor.constraint(equalTo: document.heightAnchor)
        fitting.priority = NSLayoutConstraint.Priority(490)
        bodyHeight = scroll.heightAnchor.constraint(lessThanOrEqualToConstant: max(64, maximumBodyHeight))
        NSLayoutConstraint.activate([fitting, bodyHeight].compactMap { $0 })
        if case .approval(_, let detail, _, _) = interaction.kind {
            if !detail.isEmpty {
                // Only the runtime’s fallback prompts are UI copy. Commands and arguments stay verbatim.
                let message = switch detail {
                case "请决定是否允许工具操作", "请决定是否允许此工具操作", "此请求需要在 Claude Code 中处理，你可以在这里取消。": L10n.text(detail)
                default: detail
                }
                let text = NSTextField(wrappingLabelWithString: message)
                text.isSelectable = true
                body.addArrangedSubview(text)
                text.trailingAnchor.constraint(equalTo: body.trailingAnchor, constant: -8).isActive = true
            } else {
                scroll.isHidden = true
            }
        }
    }

    private func configureActions() -> NSStackView {
        cancel.toolTip = L10n.text("卡片有焦点时按 ⌘⌫")
        previous.toolTip = L10n.text("上一题")
        previous.setAccessibilityLabel(L10n.text("上一题"))
        previous.setAccessibilityIdentifier("interaction-previous")
        next.setAccessibilityIdentifier("interaction-next")
        submitButton.setAccessibilityIdentifier("interaction-submit")
        submitButton.contentTintColor = .controlAccentColor
        answers.spacing = 8
        if case .approval = interaction.kind {
            optionButtons = options.enumerated().map { index, option in
                let label = option.displayLabel
                let button = ConversationActionButton(digitShortcuts ? runtimeOptionTitle(label, at: index) : label) { [weak self] in
                    self?.reply(.decision(optionId: option.id))
                }
                button.toolTip = digitShortcuts && index < 9 ? L10n.text("卡片有焦点时按 {value}", index + 1) : label
                answers.addArrangedSubview(button)
                return button
            }
        } else {
            for button in [previous, next, submitButton] { answers.addArrangedSubview(button) }
        }
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.widthAnchor.constraint(equalToConstant: 16).isActive = true
        spinner.heightAnchor.constraint(equalToConstant: 16).isActive = true
        let footer = NSStackView(views: [cancel, NSView(), spinner, answers])
        footer.spacing = 8
        return footer
    }

    private func scheduleUpdate() {
        guard !updateScheduled else { return }
        updateScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            updateScheduled = false
            update()
        }
    }

    private func scheduleFocusRequest() {
        DispatchQueue.main.async { [weak self] in
            guard let self, window != nil, tab?.takeInteractionFocusRequest() == true else { return }
            takeKeyboard()
        }
    }

    private func update() {
        restoreFocusAfterReply()
        let status = store.interactionReplyStatus(interaction.id)
        let writable = store.canReply(to: interaction)
        let remaining = store.pendingInteractions.count - 1
        counter.stringValue = questions.count > 1 ? "\(page + 1) / \(questions.count)" : ""
        counter.isHidden = questions.count < 2
        hint.stringValue = remaining > 0 ? L10n.text("另有 {value} 项", remaining) : (isAsync && !readOnly ? L10n.text("可稍后回答") : "")
        hint.isHidden = hint.stringValue.isEmpty
        let problem = store.interactionReplyFailure(interaction.id)
        failure.stringValue = problem.map { L10n.text("回答未发送：{value}", $0) } ?? ""
        failure.toolTip = problem
        failure.isHidden = problem == nil
        if let status {
            spinner.setAccessibilityLabel(status)
            spinner.startAnimation(nil)
        } else { spinner.stopAnimation(nil) }
        spinner.isHidden = status == nil
        let reason = store.interactionAccess(interaction.id)?.reason
        readOnlyHint.stringValue = reason.map(L10n.diagnostic) ?? ""
        readOnlyHint.isHidden = reason == nil
        cancel.isHidden = readOnly
        cancel.isEnabled = writable
        previous.isHidden = page == 0
        previous.isEnabled = readOnly || writable
        next.isHidden = page + 1 >= questions.count
        next.isEnabled = readOnly || writable
        submitButton.isHidden = readOnly || page + 1 < questions.count
        let unanswered = progress.firstUnanswered
        submitButton.isEnabled = writable && unanswered == nil
        let help = status ?? unanswered.map { L10n.text("请先回答第 {value} 题", $0 + 1) } ?? L10n.text("回答完毕后，卡片有焦点时按 Return")
        submitButton.toolTip = help
        submitButton.setAccessibilityHelp(help)
        for button in optionButtons { button.isEnabled = writable }
        updatePage()
        pageFields?.apply(enabled: writable)
    }

    private func updatePage() {
        guard questions.indices.contains(page), page != renderedPage || readOnly != renderedReadOnly else { return }
        pageFields?.removeFromSuperview()
        let fields = RuntimeQuestionFields(question: questions[page], draft: draft, readOnly: readOnly,
            changed: { [weak self] in self?.update() }, submit: { [weak self] in self?.submitOrAdvance() })
        pageFields = fields
        renderedPage = page
        renderedReadOnly = readOnly
        currentQuestionID = questions[page].id
        body.addArrangedSubview(fields)
        fields.trailingAnchor.constraint(equalTo: body.trailingAnchor, constant: -8).isActive = true
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
    }

    private func updateBodyHeight() {
        bodyHeight?.constant = max(64, maximumBodyHeight)
    }

    @objc private func takeKeyboard() {
        guard !readOnly else { return }
        if case .approval = interaction.kind { window?.makeFirstResponder(self); return }
        advance()
    }

    private func movePage(by offset: Int) {
        let index = page + offset
        guard questions.indices.contains(index) else { return }
        draft.page = index
        update()
        if !readOnly { focusAnswer(for: questions[index]) }
    }

    private func advance() {
        let firstUnanswered = progress.firstUnanswered
        if let index = firstUnanswered ?? questions.indices.last, index != page {
            draft.page = index
            update()
        }
        let question = firstUnanswered.map { questions[$0] }
        currentQuestionID = question?.id
        focusAnswer(for: question)
    }

    private func focusAnswer(for question: InteractionQuestion?) {
        if question?.options.isEmpty == true, let control = pageFields?.answerControl {
            window?.makeFirstResponder(control)
        } else { window?.makeFirstResponder(self) }
    }

    override func keyDown(with event: NSEvent) {
        guard store.canReply(to: interaction), !readOnly else { super.keyDown(with: event); return }
        guard !event.isARepeat else { return }
        let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
        if modifiers == .command, event.keyCode == 51 { reply(.cancel); return }
        guard modifiers.isEmpty else { super.keyDown(with: event); return }
        if !questions.isEmpty, (event.keyCode == 36 || event.keyCode == 76), case .complete(let answers) = progress { submit(answers); return }
        guard let text = event.charactersIgnoringModifiers, let digit = Int(text), (1...9).contains(digit) else {
            super.keyDown(with: event)
            return
        }
        guard digitShortcuts else { return }
        let index = digit - 1
        if options.indices.contains(index) {
            reply(.decision(optionId: options[index].id))
        } else if questions.indices.contains(page), questions[page].id == currentQuestionID,
                  pageFields?.choose(at: index) == true {
            if !questions[page].multiple { advance() }
        } else { super.keyDown(with: event) }
    }

    private func submitOrAdvance() {
        switch progress {
        case .incomplete: advance()
        case .complete(let answers): submit(answers)
        }
    }

    private func submit() {
        guard case .complete(let answers) = progress else { return }
        submit(answers)
    }

    private func submit(_ answers: [InteractionAnswer]) {
        reply(.answers(answers: answers))
    }

    private var ownsFocus: Bool {
        window?.focusedControl?.isDescendant(of: self) == true
    }

    private func reply(_ value: RuntimeInteractionReply) {
        guard store.canReply(to: interaction), !readOnly else { return }
        replyFromCard = ownsFocus
        store.replyInteraction(interaction, reply: value)
    }
}

private final class RuntimeQuestionDocument: NSView {
    override var isFlipped: Bool { true }
}
