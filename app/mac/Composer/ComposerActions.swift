import AppKit

@MainActor final class ComposerButton: NSButton {
    var perform: () -> Void = {}

    init(_ title: String, symbol: String? = nil, prominent: Bool = false) {
        super.init(frame: .zero)
        self.title = title
        bezelStyle = .rounded
        target = self
        action = #selector(invoke)
        if let symbol {
            image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
            imagePosition = .imageOnly
            isBordered = false
            setAccessibilityLabel(title)
            self.title = ""
        }
        if prominent { bezelColor = .controlAccentColor }
        setContentHuggingPriority(.required, for: .horizontal)
        setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func update(title: String, visible: Bool = true, enabled: Bool = true, help: String? = nil) {
        if self.title != title { self.title = title }
        if isHidden == visible { isHidden = !visible }
        if isEnabled != enabled { isEnabled = enabled }
        if toolTip != help {
            toolTip = help
            setAccessibilityHelp(help)
        }
    }

    @objc private func invoke() { perform() }
}

@MainActor final class ComposerActions {
    let row = NSStackView()
    let issue = NSTextField(labelWithString: "")
    let attachment = ComposerButton(L10n.text("添加附件"), symbol: "paperclip")
    let accessories = ComposerButton(L10n.text("输入详情"), symbol: "tray.full")
    let queuedActions = ComposerButton("")
    private let preparation = ComposerButton("")
    private let stop = ComposerButton("")
    private let steer = ComposerButton(L10n.text("插入本轮"))
    private let handoffText = NSTextField(labelWithString: L10n.text("正在交还控制权…"))
    private let handoff = ComposerButton("")
    private let access = ComposerButton("")
    private let cancel = ComposerButton(L10n.text("取消"))
    private let submit = ComposerButton("", prominent: true)
    private var accessPopover: NSPopover?

    init() {
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 6
        row.detachesHiddenViews = true
        for view in [queuedActions, preparation, stop, steer, handoffText, handoff, access, cancel, submit] as [NSView] {
            row.addArrangedSubview(view)
        }
        for label in [issue, handoffText] {
            label.textColor = .secondaryLabelColor
            label.lineBreakMode = .byTruncatingTail
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        attachment.setAccessibilityIdentifier("composer-attach")
        accessories.setAccessibilityIdentifier("composer-input-details")
        for button in [attachment, accessories] {
            button.setContentHuggingPriority(.defaultHigh, for: .horizontal)
            button.heightAnchor.constraint(equalToConstant: 22).isActive = true
            let minimumWidth = button.widthAnchor.constraint(greaterThanOrEqualToConstant: 18)
            minimumWidth.priority = .init(999)
            minimumWidth.isActive = true
        }
        queuedActions.isHidden = true
        queuedActions.setAccessibilityIdentifier("composer-outbox")
        preparation.setAccessibilityIdentifier("composer-continuation-preparation")
        stop.setAccessibilityIdentifier("composer-stop")
        steer.toolTip = L10n.text("插入正在运行的本轮，沿用本轮的模型和推理强度")
        cancel.keyEquivalent = "\u{1b}"
    }

    func refresh(context: ComposerContext, layout: ConversationWindowModel, submission: ComposerSubmission,
                 send: @escaping () -> Void, steer: @escaping () -> Void, resume: @escaping () -> Void) {
        let font = AppearancePreferences.shared.values.uiFont(size: 12)
        let size: NSControl.ControlSize = font.pointSize > NSFont.systemFontSize(for: .regular) ? .large : .regular
        for button in [queuedActions, preparation, stop, self.steer, handoff, access, cancel, submit] {
            if button.controlSize != size { button.controlSize = size }
            if button.font != font { button.font = font }
        }
        for label in [issue, handoffText] where label.font != font { label.font = font }
        let store = context.store
        let editing = context.editingTarget
        attachment.isHidden = !context.allowsAttachments
        attachment.isEnabled = context.allowsAttachments
        attachment.perform = { [weak layout, weak tab = context.tab, weak model = context.model] in
            guard let layout, let tab, let model else { return }
            let input = ComposerContext(tab: tab, model: model, editingTarget: editing)
            if editing == nil { layout.focusConversation(tab) }
            input.chooseAttachments()
        }
        attachment.toolTip = KeyboardShortcutSettings.shared.help(L10n.text("添加附件"), .attach)
        let actions = DeviceHub.shared?.state?.outbox.filter {
            $0.peerId == store.device.peerID && $0.conversationId == store.loadedConversationID
        } ?? []
        let queued = L10n.text("待执行操作（{value}）", actions.count)
        queuedActions.update(title: queued, visible: editing == nil && !actions.isEmpty,
                             help: actions.contains { $0.needsAttention } ? L10n.text("需要处理") : queued)
        let inputIssue = context.inputIssue(attachments: .cached)
        let message = (editing == nil ? store.currentTakeoverFailure : nil) ??
            (inputIssue == context.attachmentDeliveryIssue || inputIssue == editing?.presentedNotice ? nil : inputIssue)
        if issue.stringValue != (message ?? "") {
            issue.stringValue = message ?? ""
            issue.toolTip = message
            issue.isHidden = message == nil
        } else if message == nil {
            issue.isHidden = true
        }
        let preparationSession = editing == nil ? context.tab.continuationPreparation : nil
        preparation.update(title: preparationSession?.controlTitle ?? "", visible: preparationSession != nil,
                           enabled: preparationSession?.phase != .queueing, help: preparationSession?.status ?? L10n.text("查看接续准备"))
        preparation.perform = { [weak preparationSession, weak layout, weak tab = context.tab] in
            preparationSession?.performControlAction {
                if let tab { layout?.focusConversation(tab) }
                preparationSession?.show()
            }
        }
        stop.update(title: store.stopTitle, visible: editing == nil && store.canCancel, help: store.stopHelp)
        stop.perform = { [weak store] in store?.cancel() }
        self.steer.isHidden = editing != nil || !store.inputSubmissionAllowed || submission.action != .queue || !store.followUp.canSteer
        self.steer.isEnabled = context.canSteer
        self.steer.perform = steer

        let control = editing == nil ? store.controlCommand : nil
        let showHandoff = control?.action == .cancelRelease || control?.action == .resume || control?.action == .takeover
        handoffText.isHidden = control?.action != .cancelRelease
        let takingOver = control?.action == .takeover && store.pendingOperations[.handoff] != nil
        handoff.update(title: takingOver ? L10n.text("正在接管…") : control?.action == .takeover ? L10n.text("接管") : control?.title ?? "", visible: showHandoff, enabled: control?.enabled == true,
                       help: control?.action == .resume ? L10n.text("控制权已交还，草稿可继续编辑") : nil)
        handoff.perform = { [weak store, weak handoff] in
            if let control, showHandoff { store?.changeControl(control, in: handoff?.window) }
        }

        let external = editing == nil ? store.followUp.externalController : nil
        let lockMessage = external.map { owner in
            var lines = [store.inputSubmissionAllowed
                ? L10n.text("发送后由 {value} 执行。", L10n.text(owner.name))
                : L10n.text("当前由 {value} 控制，暂不能发送。", L10n.text(owner.name))]
            if owner.usesOwnerSettings { lines.append(L10n.text("沿用持有方的模型、推理强度和权限。")) }
            if let reason = owner.takeover.unavailableReason {
                lines.append(L10n.diagnostic(reason))
            }
            if let failure = store.currentTakeoverFailure { lines.append(failure) }
            return lines.joined(separator: "\n\n")
        } ?? (editing == nil && !showHandoff ? store.inputLockMessage : nil)
        if access.toolTip != lockMessage { accessPopover?.close() }
        access.update(title: external.map { L10n.text("由 {value} 控制", L10n.text($0.name)) } ?? store.inputAccess.composerTitle, visible: lockMessage != nil, help: lockMessage)
        access.perform = { [weak self] in
            if let lockMessage { self?.showAccess(lockMessage) }
        }
        cancel.isHidden = editing?.cancel == nil
        cancel.isEnabled = editing?.canCancel == true
        cancel.perform = editing?.cancel ?? {}
        let disabledHelp: String? = {
            guard !submission.enabled else { return nil }
            switch submission.action {
            case .sending, .queueing, .stopping, .resuming: return submission.action.title
            default: break
            }
            if context.model.isComposing { return L10n.text("请先确认输入法组词") }
            if let inputIssue { return inputIssue }
            if context.chosenModelUnavailable && context.retainedQueueModelName == nil { return L10n.text("所选模型不可用，请重新选择") }
            if context.model.isEmpty, context.model.attachments.isEmpty, editing?.retainedAttachments.isEmpty != false {
                return context.allowsAttachments ? L10n.text("请输入消息或添加附件") : L10n.text("请输入消息")
            }
            if store.isShuttingDown { return L10n.text("设备正在关闭") }
            if submission.action == .queue { return L10n.text("本轮暂不支持排队，请在结束后发送") }
            return nil
        }()
        submit.menu = nil
        if let editing {
            submit.setAccessibilityIdentifier("message-editor-submit")
            submit.update(title: editing.submitTitle, enabled: submission.canSubmitDraft, help: disabledHelp ?? editing.submitTitle)
            submit.perform = send
        } else {
            submit.setAccessibilityIdentifier("composer-submit")
            submit.update(title: submission.action.title,
                          visible: (external != nil ? store.inputSubmissionAllowed : !showHandoff && lockMessage == nil) && submission.action != .none,
                          enabled: submission.enabled,
                          help: disabledHelp ?? (submission.action == .resume ? store.continueHelp : submission.action == .queue ? L10n.text("本轮结束后发送") : L10n.text("发送消息")))
            submit.perform = submission.action == .resume ? resume : send
            if submission.canSubmitDraft, context.offersDailyException {
                let menu = NSMenu.workspace()
                let title = submission.action == .queue ? L10n.text("忽略每日上限并排队") : L10n.text("忽略每日上限并发送")
                menu.command(title) { [weak tab = context.tab, weak model = context.model] in
                    guard let tab, let model else { return }
                    ComposerContext(tab: tab, model: model).send(ignoreDailyLimit: true)
                }
                submit.menu = menu
            }
        }
    }

    private func showAccess(_ message: String) {
        guard access.window?.isVisible == true, NSApp.activationPolicy() != .prohibited else { return }
        let label = NSTextField(wrappingLabelWithString: message)
        label.isSelectable = true
        label.preferredMaxLayoutWidth = 268
        let content = NSViewController()
        let size = NSSize(width: 300, height: ceil(label.fittingSize.height) + 32)
        content.view = NSView(frame: NSRect(origin: .zero, size: size))
        label.frame = content.view.bounds.insetBy(dx: 16, dy: 16)
        content.view.addSubview(label)
        let popover = NSPopover()
        popover.behavior = .transient
        popover.contentSize = size
        popover.contentViewController = content
        accessPopover = popover
        popover.show(relativeTo: access.bounds, of: access, preferredEdge: .maxY)
    }
}
