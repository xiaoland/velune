import AppKit
import Combine
import VeluneBindings

private struct RemoteComposerState: Equatable {
    let phase: ControllerPhase?
    let operations: [OutboxItem]

    init(_ state: RemoteServiceSnapshot?, peer: String) {
        phase = state?.controllers.first(where: { $0.peerId == peer })?.phase
        operations = state?.outbox.filter { $0.peerId == peer } ?? []
    }
}

@MainActor final class ComposerViewController: NSViewController {
    private(set) var store: ConversationStore
    private(set) var model: ComposerModel
    private let layout: ConversationWindowModel
    private var inputTab: ConversationTab?
    private let send: () -> Void
    private let steer: () -> Void
    private let submission: () -> ComposerSubmission
    private let resume: () -> Void
    private var fillsHeight: Bool
    private let editorMinimumHeight: CGFloat
    private let followsWorkspaceFocus: Bool
    private var recipient: String?
    private var editingTarget: ComposerEditingTarget?
    private var interactionEnabled = true
    private var hasAttachmentIssue = false
    private var recipientDescription = ""

    let editor: ComposerEditorController
    let execution = ExecutionBarView()
    let actions = ComposerActions()
    private let attachments = ComposerAttachmentsView()
    private let recipientLabel = NSTextField(labelWithString: "")
    private let recipientCaption = NSTextField(labelWithString: L10n.text("发往"))
    private let attachmentCaption = NSTextField(labelWithString: L10n.text("附件"))
    private let failure = NSTextField(wrappingLabelWithString: "")
    private let footer = ComposerFooterView()
    private let nativeDraftRow = NSStackView()
    private let nativeDraftLabel = NSTextField(labelWithString: L10n.text("来自 Codex 的草稿"))
    private let clearNativeDraftButton = NSButton(title: L10n.text("清除草稿"), target: nil, action: nil)
    private let preparation = ContinuationPreparationPresenter()
    private let accessories = ComposerAccessoriesPopover()
    private var subscriptions = Set<AnyCancellable>()
    private var focusSubscriptions = Set<AnyCancellable>()
    private var preparationObservation: AnyCancellable?
    private weak var observedPreparation: ContinuationPreparationSession?
    private var updateScheduled = false
    private var refreshedTurn: NextTurn?
    private var loadedConversation: String?
    private var presentedInput = false

    private var context: ComposerContext {
        ComposerContext(tab: inputTab ?? layout.conversationTab(for: store), model: model, editingTarget: editingTarget)
    }
    private var preferred = ComposerTextView.minimumHeight + 54
    var preferredHeight: CGFloat { preferred }
    private(set) var minimumHeight = ComposerTextView.minimumHeight + 54
    var onPreferredHeightChange: ((CGFloat) -> Void)?
    var isFooterWrapped: Bool { footer.isWrapped }

    init(store: ConversationStore, model: ComposerModel, layout: ConversationWindowModel,
         send: @escaping () -> Void, steer: @escaping () -> Void, submission: @escaping () -> ComposerSubmission,
         resume: @escaping () -> Void, fillsHeight: Bool = false, editorMinimumHeight: CGFloat = 0,
         recipient: String? = nil, editingTarget: ComposerEditingTarget? = nil, inputTab: ConversationTab? = nil,
         followsWorkspaceFocus: Bool = false) {
        self.store = store
        self.model = model
        self.layout = layout
        self.send = send
        self.steer = steer
        self.submission = submission
        self.resume = resume
        self.fillsHeight = fillsHeight
        self.editorMinimumHeight = editorMinimumHeight
        self.followsWorkspaceFocus = followsWorkspaceFocus
        self.recipient = recipient
        self.editingTarget = editingTarget
        self.inputTab = inputTab
        editor = ComposerEditorController(model: model)
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override func loadView() {
        let surface = ComposerSurfaceView()
        surface.controller = self
        view = surface
        for subview in [recipientLabel, failure, recipientCaption, attachmentCaption, attachments, editor.scrollView, footer, nativeDraftRow] as [NSView] { surface.addSubview(subview) }
        footer.configure(execution: execution, actions: actions)
        nativeDraftRow.orientation = .horizontal
        nativeDraftRow.alignment = .centerY
        nativeDraftRow.spacing = 8
        nativeDraftRow.addArrangedSubview(nativeDraftLabel)
        nativeDraftRow.addArrangedSubview(clearNativeDraftButton)
        nativeDraftLabel.textColor = .secondaryLabelColor
        nativeDraftLabel.lineBreakMode = .byTruncatingTail
        clearNativeDraftButton.bezelStyle = .inline
        clearNativeDraftButton.target = self
        clearNativeDraftButton.action = #selector(clearNativeDraft)
        recipientLabel.lineBreakMode = .byTruncatingMiddle
        recipientLabel.textColor = .secondaryLabelColor
        recipientCaption.textColor = .secondaryLabelColor
        attachmentCaption.textColor = .secondaryLabelColor
        failure.textColor = .systemRed
        editor.reportHeight = { [weak self] _ in self?.view.needsLayout = true }
        editor.placeMenu = { [weak self] in
            guard let self, editingTarget == nil else { return nil }
            return layout.placeMenuItem(for: .composer)
        }
        editor.bindTarget = { [weak self] in self?.bindInput() }
        editor.allowsFileDrops = { [weak self] in self?.allowsDrops == true }
        editor.focused = { [weak self] in
            guard let self, editingTarget == nil, !followsWorkspaceFocus else { return }
            layout.focusConversation(context.tab)
        }
        editor.submit = { [weak self] in self?.submitDraft() }
        editor.steer = { [weak self] in
            guard let self, interactionEnabled, editingTarget == nil else { return }
            steer()
        }
        actions.accessories.perform = { [weak self] in
            guard let self else { return }
            accessories.show(above: actions.accessories, context: context, failure: failure.toolTip)
        }
        observeInput()
        refresh()
    }

    func update(model: ComposerModel, recipient: String? = nil, editingTarget: ComposerEditingTarget? = nil) {
        update(store: store, model: model, recipient: recipient, editingTarget: editingTarget, inputTab: inputTab)
    }

    func update(store: ConversationStore, model: ComposerModel, recipient: String? = nil,
                editingTarget: ComposerEditingTarget? = nil, inputTab: ConversationTab? = nil) {
        let identityChanged = self.store !== store || self.model !== model || self.inputTab !== inputTab
        self.store = store
        self.model = model
        self.inputTab = inputTab
        self.recipient = recipient
        self.editingTarget = editingTarget
        guard isViewLoaded else { return }
        if identityChanged {
            accessories.close()
            observeInput()
        }
        refresh()
    }

    func setInteractionEnabled(_ enabled: Bool) {
        if interactionEnabled != enabled {
            interactionEnabled = enabled
            refresh()
        }
    }

    func setFillsHeight(_ value: Bool) {
        guard fillsHeight != value else { return }
        fillsHeight = value
        if isViewLoaded { view.needsLayout = true }
    }

    private func observeInput() {
        subscriptions.removeAll()
        for publisher in [store.objectWillChange, model.objectWillChange, layout.objectWillChange,
                          AppearancePreferences.shared.objectWillChange, KeyboardShortcutSettings.shared.objectWillChange] {
            publisher.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        }
        if let peer = store.device.peerID, let hub = DeviceHub.shared {
            hub.$state.map { RemoteComposerState($0, peer: peer) }.removeDuplicates()
                .sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
            actions.queuedActions.perform = { [weak self, weak hub] in
                guard let self, let hub else { return }
                SettingsControls.sheet(self, OutboxController(hub: hub), title: L10n.text("待执行操作"))
            }
        }
        store.device.composerInputs.changes.sink { [weak self] _ in
            self?.scheduleRefresh()
            DispatchQueue.main.async { [weak self] in
                guard let self, self.editingTarget == nil else { return }
                self.refreshActiveCompletion()
            }
        }.store(in: &subscriptions)
        store.device.directory.$workingDirectoryProjects.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async { self?.refreshActiveCompletion() }
        }.store(in: &subscriptions)
        store.device.$runtimeInstances.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async { self?.refreshActiveCompletion() }
        }.store(in: &subscriptions)
    }

    private func scheduleRefresh() {
        guard !updateScheduled else { return }
        updateScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            updateScheduled = false
            refresh()
        }
    }

    func refresh() {
        guard isViewLoaded else { return }
        let context = self.context
        let editable = interactionEnabled && context.inputEditable
        let canAutoFocus = (editingTarget != nil || layout.commandTab === context.tab)
            && view.window?.focusedControl == nil
        editor.update(model: model, placeholder: placeholder, editable: editable)
        if editingTarget != nil { bindInput() }
        if refreshedTurn != context.nextTurn || loadedConversation != store.loadedConversationID {
            let loadChanged = loadedConversation != store.loadedConversationID
            loadedConversation = store.loadedConversationID
            refreshedTurn = context.nextTurn
            refreshActiveCompletion()
            if loadChanged, canAutoFocus, editingTarget == nil, store.isUnsentConversation, !followsWorkspaceFocus {
                model.focusWhenShown()
            }
        }

        let session = editingTarget == nil ? context.tab.continuationPreparation : nil
        if observedPreparation !== session {
            observedPreparation = session
            preparationObservation = session?.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }
        }
        let current = editingTarget == nil ? submission() : context.submission()
        actions.refresh(context: context, layout: layout, submission: current,
                        send: { [weak self] in self?.submitDraft() }, steer: steer, resume: resume)
        execution.update(context: context, window: layout)
        attachments.update(context)

        let appearance = AppearancePreferences.shared.values
        nativeDraftRow.isHidden = editingTarget != nil || !store.device.composerInputs.isCodexDraft(model.id)
        nativeDraftLabel.font = appearance.uiFont(size: 11)
        clearNativeDraftButton.font = appearance.uiFont(size: 11)
        clearNativeDraftButton.isEnabled = editable
        recipientLabel.font = appearance.uiFont(size: 11)
        recipientCaption.font = appearance.uiFont(size: 11)
        attachmentCaption.font = appearance.uiFont(size: 11)
        recipientDescription = recipient.map { L10n.text("发往：{value}", $0) } ?? ""
        recipientLabel.toolTip = recipient
        recipientLabel.setAccessibilityLabel(recipientDescription)
        let attachmentFailure = context.attachmentDeliveryIssue
        hasAttachmentIssue = attachmentFailure != nil
        let failureText = attachmentFailure ?? (store.canRecoverContinuation
            ? L10n.text("原生副本已创建。提交时可先完成关联。")
            : (editingTarget == nil && store.isUnsentConversation ? store.creationFailure : nil))
        failure.font = appearance.uiFont(size: 13)
        failure.stringValue = failureText ?? ""
        failure.toolTip = failureText
        failure.isHidden = failureText == nil
        failure.maximumNumberOfLines = attachmentFailure == nil ? 1 : 0
        failure.lineBreakMode = attachmentFailure == nil ? .byTruncatingTail : .byWordWrapping
        accessories.update(context, failure: failureText)
        if let surface = view as? ComposerSurfaceView {
            if surface.window != nil {
                // 自动聚焦仅填补首次挂载时的空焦点。切换窗格和重绑草稿不代表请求输入。
                if !presentedInput, canAutoFocus { model.focusWhenShown() }
                presentedInput = true
                if editingTarget == nil { preparation.refresh(tab: context.tab, window: layout, host: surface) }
            }
            surface.needsLayout = true
        }
    }

    @objc private func clearNativeDraft() { model.captureDraft().clearIfUnchanged() }

    private func bindInput() {
        context.bindInput()
        model.resolveSlash = editingTarget == nil ? { [weak layout, weak store] command in
            guard let layout, let store else { return nil }
            return layout.resolveComposerCommand(command, for: store)
        } : nil
    }

    private func submitDraft() {
        if store.canRecoverContinuation {
            ToolUI.confirm(in: view.window, title: L10n.text("完成原生副本关联？"),
                           detail: L10n.text("关联完成后，可以在该会话继续发送草稿。"),
                           action: L10n.text("完成关联")) { [weak self] in self?.store.recoverContinuationAssociation() }
            return
        }
        guard interactionEnabled else { return }
        if editingTarget != nil, !context.submission().canSubmitDraft { return }
        send()
    }

    private func refreshActiveCompletion() {
        guard model.store === store, model.textView === editor.textView,
              editor.textView.isEditable, let window = editor.textView.window, window.firstResponder === editor.textView else { return }
        model.updateCompletion()
    }

    private var placeholder: String {
        if editingTarget != nil { return L10n.text("编辑消息内容…") }
        if store.loadedParentConversationID != nil { return L10n.text("子代理会话由父会话继续") }
        if !store.inputSubmissionAllowed { return store.inputAccess.composerPlaceholder }
        let mode = KeyboardShortcutSettings.shared.sendMode
        if store.inputAccess == .externalQueue { return L10n.text("{value} 排队，等待持有方执行", mode.sendKey) }
        guard store.isGenerating else {
            return mode == .returnSends ? L10n.text("输入消息，Return 发送，⇧Return 换行，/ 命令") : L10n.text("输入消息，⌘Return 发送，/ 命令")
        }
        if !store.canQueue { return L10n.text("正在回答；可继续编辑，结束后发送") }
        return store.followUp.canSteer ? L10n.text("{0} 排队，{1} 插入本轮（沿用模型）", mode.sendKey, mode.steerKey) : L10n.text("{value} 排队，本轮结束后发送", mode.sendKey)
    }

    func movedToWindow(_ window: NSWindow?) {
        focusSubscriptions.removeAll()
        if let window {
            for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
                NotificationCenter.default.publisher(for: name, object: window)
                    .sink { [weak self] note in
                        guard let self else { return }
                        editor.scrollView.needsDisplay = true
                        if model.textView === editor.textView {
                            if note.name == NSWindow.didResignKeyNotification { model.setCompletion(nil) }
                            else { refreshActiveCompletion() }
                        }
                        scheduleRefresh()
                    }.store(in: &focusSubscriptions)
            }
            scheduleRefresh()
        } else {
            preparation.dismiss()
            accessories.close()
        }
    }

    func place(in bounds: NSRect) {
        let hasAttachments = !model.attachments.isEmpty || !(editingTarget?.retainedAttachments.isEmpty ?? true)
        let wing: CGFloat = hasAttachments ? 208 : recipient == nil ? 0 : 156
        let reserved = 2 * (wing + 16)
        let wide = wing > 0 && bounds.width - 32 >= 640 + reserved
        let (x, width) = AppearancePreferences.shared.values.composerColumn(in: bounds, reserved: wide ? reserved : 0)
        let footerHeight = footer.measure(width: width)
        let label = wide ? recipient ?? "" : recipientDescription
        if recipientLabel.stringValue != label { recipientLabel.stringValue = label }
        recipientLabel.isHidden = recipient == nil
        let recipientLines = wide && bounds.height >= 110 ? 3 : 1
        if recipientLabel.maximumNumberOfLines != recipientLines {
            recipientLabel.maximumNumberOfLines = recipientLines
            recipientLabel.lineBreakMode = recipientLines > 1 ? .byWordWrapping : .byTruncatingMiddle
            recipientLabel.cell?.truncatesLastVisibleLine = recipientLines > 1
        }
        let recipientHeight: CGFloat = wide || recipient == nil ? 0 : ceil(recipientLabel.fittingSize.height) + 8
        let minimumField = max(ComposerTextView.minimumHeight, editorMinimumHeight)
        let failureBounds = NSRect(x: 0, y: 0, width: width, height: CGFloat.greatestFiniteMagnitude)
        let failureHeight: CGFloat = failure.toolTip == nil ? 0 : ceil(failure.cell?.cellSize(forBounds: failureBounds).height ?? failure.fittingSize.height) + 8
        let nativeDraftHeight = nativeDraftRow.isHidden ? 0 : ceil(nativeDraftRow.fittingSize.height) + 6
        let minimum = 24 + footerHeight + 8 + recipientHeight + nativeDraftHeight + minimumField + (hasAttachmentIssue ? failureHeight : 0)
        minimumHeight = minimum
        let attachmentsHeight: CGFloat = !wide && hasAttachments ? 36 + 8 : 0
        let accessoriesHeight = (hasAttachmentIssue ? 0 : failureHeight) + attachmentsHeight
        let compact = fillsHeight && bounds.height > 0 && bounds.height < minimum + accessoriesHeight
        actions.accessories.isHidden = !compact || accessoriesHeight == 0
        let visibleAccessories: CGFloat = compact ? 0 : accessoriesHeight
        let naturalField = max(editor.measuredHeight, minimumField)
        let fieldHeight = fillsHeight ? max(minimumField, bounds.height - (minimum - minimumField) - visibleAccessories) : naturalField
        let newPreferred = minimum - minimumField + naturalField + accessoriesHeight
        if preferred != newPreferred {
            preferred = newPreferred
            view.invalidateIntrinsicContentSize()
            onPreferredHeightChange?(newPreferred)
        }
        if editingTarget == nil, fillsHeight, layout.composerMinimumHeight != minimum {
            let model = layout
            DispatchQueue.main.async { [weak self, weak model] in
                guard let self, view.window != nil, model?.composerMinimumHeight != minimumHeight else { return }
                model?.composerMinimumHeight = minimumHeight
            }
        }

        var y = bounds.minY + 14
        footer.frame = NSRect(x: x, y: y, width: width, height: footerHeight)
        y += footerHeight + 8
        if nativeDraftHeight > 0 {
            nativeDraftRow.frame = NSRect(x: x, y: y, width: width, height: nativeDraftHeight - 6)
            y += nativeDraftHeight
        }
        editor.textView.canGrow = !fillsHeight && fieldHeight < ComposerTextView.maximumHeight
        editor.scrollView.frame = NSRect(x: x, y: y, width: width, height: fieldHeight)
        y += fieldHeight
        attachments.setVertical(wide)
        attachments.isHidden = !hasAttachments || !wide && compact
        if !wide && !attachments.isHidden {
            attachments.frame = NSRect(x: x, y: y + 8, width: width, height: attachmentsHeight - 8)
            y += attachmentsHeight
        }
        failure.isHidden = failureHeight == 0 || compact && !hasAttachmentIssue
        if !failure.isHidden {
            failure.frame = NSRect(x: x, y: y + 8, width: width, height: failureHeight - 8)
            y += failureHeight
        }
        recipientCaption.isHidden = !wide || recipient == nil
        attachmentCaption.isHidden = !wide || !hasAttachments
        if wide {
            placeWings(center: editor.scrollView.frame, top: y, width: wing)
        } else if !recipientLabel.isHidden {
            recipientLabel.frame = NSRect(x: x, y: y + 8, width: width, height: recipientHeight - 8)
        }
        if model.textView === editor.textView { model.repositionCompletion() }
    }

    private func placeWings(center: NSRect, top: CGFloat, width: CGFloat) {
        let left = center.minX - width - 16
        let right = center.maxX + 16
        if !recipientCaption.isHidden {
            let captionHeight = ceil(recipientCaption.fittingSize.height)
            let titleSpace = NSSize(width: width, height: max(0, top - footer.frame.minY - captionHeight - 4))
            let titleHeight = ceil(recipientLabel.sizeThatFits(titleSpace).height)
            recipientCaption.frame = NSRect(x: left, y: top - captionHeight, width: width, height: captionHeight)
            recipientLabel.frame = NSRect(x: left, y: top - captionHeight - 4 - titleHeight, width: width, height: titleHeight)
        }
        if !attachmentCaption.isHidden {
            let captionHeight = ceil(attachmentCaption.fittingSize.height)
            let bottom = footer.frame.minY
            attachmentCaption.frame = NSRect(x: right, y: top - captionHeight, width: width, height: captionHeight)
            attachments.frame = NSRect(x: right, y: bottom, width: width, height: max(0, top - captionHeight - 4 - bottom))
        }
    }
}

extension ComposerViewController {
    func contextMenu() -> NSMenu? {
        guard editingTarget == nil else { return nil }
        let input = context
        let menu = NSMenu()
        if !input.store.isSideChat {
            let submenu = NSMenu()
            submenu.addItem(ClosureMenuItem(L10n.text("新建草稿")) { [weak layout, weak tab = input.tab] in
                if let tab { layout?.newComposerDraft(for: tab) }
            })
            let alternatives = input.draftAlternatives
            if !alternatives.isEmpty { submenu.addItem(.separator()) }
            for item in alternatives {
                submenu.addItem(ClosureMenuItem(composerDraftLabel(item)) { [weak layout, weak tab = input.tab] in
                    if let tab { layout?.selectComposerDraft(item, for: tab) }
                })
            }
            let item = NSMenuItem(title: L10n.text("草稿"), action: nil, keyEquivalent: "")
            item.submenu = submenu
            menu.addItem(item)
        }
        menu.addItem(layout.placeMenuItem(for: .composer))
        return menu
    }

    var allowsDrops: Bool { interactionEnabled && context.allowsAttachments }
    func dropFiles(_ urls: [URL]) -> Bool {
        guard allowsDrops else { return false }
        context.bindInput()
        return model.addAttachments(urls)
    }

}
