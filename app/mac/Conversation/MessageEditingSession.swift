import AppKit
import Combine
import VeluneBindings

enum MessageEditPresentation: String, CaseIterable, Identifiable {
    case sheet, floating
    static let preferenceKey = "messageEditPresentation"
    var id: Self { self }
    var title: String { self == .sheet ? L10n.text("随窗口弹出") : L10n.text("浮动窗口") }
    static var preferred: Self {
        Self(rawValue: UserDefaults.standard.string(forKey: preferenceKey) ?? "") ?? .sheet
    }
}

@MainActor final class MessageEditingSession: ObservableObject, Identifiable {
    let id = UUID()
    let source: MessageEdit.Source
    @Published private(set) var presentation: MessageEditPresentation
    let tab: ConversationTab
    var store: ConversationStore { tab.store }
    var editor: ComposerModel { tab.composer }
    @Published private(set) var placement: EditPlacement {
        didSet { if placement != oldValue { history.changePlacement() } }
    }
    private var placementWasChosen = false
    private var placementObservation: AnyCancellable?
    @Published private var history: MessageEditHistory
    @Published private(set) var choices: ConversationChoices
    @Published private(set) var failure: String?
    private var deliveryUnconfirmed = false
    @Published private(set) var submitting = false
    var onClose: () -> Void = {}
    private var nativeEditor: MessageEditorViewController?

    func editorController(window: ConversationWindowModel, source: ConversationTab) -> MessageEditorViewController {
        if let nativeEditor { return nativeEditor }
        let controller = MessageEditorViewController(session: self, window: window, source: source)
        nativeEditor = controller
        return controller
    }
    #if VELUNE_DEV_CHECKS
    private var previewHistoryChanged = false
    #endif
    private var closed = false
    private let attachments: MessageEditAttachments
    private let originalText: String
    private var quitEditObservations: Set<AnyCancellable> = []

    var hasUnsavedChanges: Bool {
        !closed && (editor.submission != originalText || editor.attachments != attachments.urls
            || choices != source.choices || placementWasChosen || editor.isComposing || submitting)
    }

    var window: NSWindow? { nativeEditor?.viewIfLoaded?.window }

    static var openSessions: [MessageEditingSession] {
        ConversationWindowModel.liveWindows.flatMap(\.conversationTabs).compactMap(\.editing)
    }

    init(source: MessageEdit.Source, presentation: MessageEditPresentation = .preferred,
         attachmentsDirectory: URL? = nil) {
        self.source = source
        self.presentation = presentation
        choices = source.choices
        placement = source.allowsReplacement ? .inPlace : .fork
        history = MessageEditHistory(revision: source.original.revision)
        let editingStore = ConversationStore(device: source.address.device)
        tab = ConversationTab(store: editingStore, start: .open(source.address.conversationID))
        let text = source.message.blocks.compactMap { if case .text(let text) = $0 { return text }; return nil }.joined(separator: "\n")
        originalText = text
        let editingModel = tab.composer
        attachments = MessageEditAttachments(source: source, editor: editingModel,
            directory: (attachmentsDirectory ?? editingStore.attachmentsDirectory).appendingPathComponent("message-edits", isDirectory: true)
                .appendingPathComponent(id.uuidString, isDirectory: true))
        editingModel.attach(editingStore, policy: .messageEdit)
        editingModel.fillIfEmpty(text, attachments: attachments.urls)
        attachments.onChange = { [weak self] in self?.objectWillChange.send() }
        editor.objectWillChange.sink { _ in AuxiliaryWindows.shared.notifyQuitEditsChanged() }
            .store(in: &quitEditObservations)
        objectWillChange.sink { _ in AuxiliaryWindows.shared.notifyQuitEditsChanged() }
            .store(in: &quitEditObservations)
    }

    func start() {
        guard !closed else { return }
        if placementObservation == nil {
            placementObservation = store.objectWillChange.sink { [weak self] _ in
                DispatchQueue.main.async {
                    self?.adoptAvailablePlacementDefault()
                    self?.prepareHistoryConfirmation()
                }
            }
        }
        tab.activate(); loadTargetCatalog(); adoptAvailablePlacementDefault()
        attachments.start()
    }
    private func adoptAvailablePlacementDefault() {
        guard !closed, !placementWasChosen, inPlaceAvailable, placement != .inPlace else { return }
        placement = .inPlace
    }
    func choosePlacement(_ value: EditPlacement) {
        guard !closed, !submitting else { return }
        placementWasChosen = true
        placement = value
        prepareHistoryConfirmation()
    }

    private var currentRevision: String? {
        guard !store.isOpeningConversation, store.loadedAddress == source.address else { return nil }
        return store.editability(of: source.message.id)?.revision
    }

    var confirmationRevision: String? {
        guard let revision = currentRevision, history.isAwaitingConfirmation(revision, placement: placement) else { return nil }
        return revision
    }

    private func prepareHistoryConfirmation() {
        guard !closed, history.isRefreshing, !store.historyReadPending,
              let revision = currentRevision, targetIssue == nil else { return }
        history.observeProjection(revision: revision, placement: placement)
    }
    func retryAttachment(_ url: URL) {
        guard !closed, !submitting else { return }
        attachments.retry(url)
    }
    func setPresentation(_ value: MessageEditPresentation) { presentation = value }
    func loadTargetCatalog() {
        guard store.loadedAddress == source.address, let runtime = choices.runtimeID else { return }
        store.loadModelCatalog(runtimeID: runtime)
    }
    static func owning(window: NSWindow?) -> MessageEditingSession? {
        guard let window else { return nil }
        return openSessions.first { $0.window === window }
    }
    var next: NextTurn? {
        guard let runtimeID = choices.runtimeID,
              store.device.enabledRuntimeInstances.contains(where: { $0.id == runtimeID }) else { return nil }
        return store.resolve(kept: choices, editingMessageID: source.message.id)
    }
    var historyChanged: Bool {
        #if VELUNE_DEV_CHECKS
        if store.isPreview { return previewHistoryChanged }
        #endif
        guard let currentRevision else { return false }
        return history.isAwaitingConfirmation(currentRevision, placement: placement)
    }
    var historyNotice: String? {
        if let targetIssue { return targetIssue }
        guard historyChanged else { return nil }
        return placement == .inPlace
            ? L10n.text("历史已有变化。确认后将替换这条消息及其后的当前内容；编辑副本仍保留。")
            : L10n.text("历史已有变化。确认后将按当前历史在新会话继续；原会话保留。")
    }
    var noticeText: String? {
        if let failure, confirmationRevision == nil || targetIssue != nil { return failure }
        return executionIssue ?? (next?.chosenModelUnavailable == true ? L10n.text("编辑副本已保留。请重新选择模型后发送。") : nil)
            ?? historyNotice ?? failure
    }
    var noticeHelp: String? {
        guard let failure, let noticeText, noticeText != failure else { return noticeText }
        return noticeText + "\n" + failure
    }
    private var targetIssue: String? {
        guard !store.isPreview, !store.isOpeningConversation, store.loadedAddress == source.address else { return nil }
        if store.messageEditingRuntimeID != source.contextRuntimeID { return L10n.text("原消息的会话来源已变化，无法继续提交；编辑副本仍保留。") }
        guard let eligibility = store.editability(of: source.message.id) else {
            return store.snapshot?.followUp.editUnavailableReason.map(L10n.diagnostic)
                ?? L10n.text("暂时无法确认原消息的编辑状态；编辑副本仍保留。")
        }
        guard eligibility.revision != nil else {
            return L10n.text("当前执行端未提供编辑版本，无法安全提交；请重新连接后再打开编辑，当前副本仍保留。")
        }
        if placement == .inPlace, !eligibility.inPlace {
            return L10n.text("当前无法在原会话替换后续内容，请选择新会话继续；编辑副本仍保留。")
        }
        return nil
    }
    var inPlaceAvailable: Bool {
        if store.isPreview || store.isOpeningConversation { return source.allowsReplacement }
        return store.editability(of: source.message.id)?.inPlace == true
    }
    var needsPlacement: Bool { source.allowsReplacement || inPlaceAvailable }
    var canSubmit: Bool {
        guard !closed, !submitting, !history.isRefreshing, !store.submissionInProgress, !store.isShuttingDown,
              currentRevision != nil, targetIssue == nil, attachments.issue == nil,
              let next, next.canStart else { return false }
        return !editor.isComposing && (!editor.isEmpty || !editor.attachments.isEmpty)
    }
    var submission: ComposerSubmission {
        if submitting { return .pending(.sending) }
        let input = ComposerSubmission.Input(hasContent: !editor.isEmpty || !editor.attachments.isEmpty, isComposing: editor.isComposing)
        return input.idle(canSend: canSubmit)
    }
    private var executionIssue: String? {
        if let next, next.chosenModelUnavailable {
            switch next.modelUnavailableReason {
            case .providerDisabled, .routeDisabled: return L10n.text("所选模型已停用。请启用对应提供商或模型路由，或重新选择模型。")
            case .noAvailableMembers: return L10n.text("所选模型路由没有可用成员。请调整路由成员，或重新选择模型。")
            case .missing, nil: return L10n.text("所选模型在此设备不可用，请重新选择")
            }
        }
        if next?.chosenPermissionUnavailable == true { return L10n.text("所选权限模式不可用，请重新选择") }
        if let runtime = choices.runtimeID, !store.device.enabledRuntimeInstances.contains(where: { $0.id == runtime }) {
            return L10n.text("代理不可用")
        }
        return (placement == .inPlace ? store.inputLockMessage : nil) ?? targetIssue ?? (history.isRefreshing ? L10n.text("正在核对原会话，请稍候。") : nil)
            ?? store.effortPreparationIssue(for: next) ?? attachments.issue
    }
    private var submitTitle: String {
        if submitting { return L10n.text("正在发送…") }
        switch (placement, confirmationRevision != nil) {
        case (.inPlace, false): return L10n.text("替换并发送")
        case (.inPlace, true): return L10n.text("确认替换并发送")
        case (.fork, false): return L10n.text("新建并发送")
        case (.fork, true): return L10n.text("确认新建并发送")
        }
    }
    var target: ComposerEditingTarget {
        ComposerEditingTarget(nextTurn: next,
                              issue: executionIssue,
                              enabled: canSubmit,
                              submitTitle: submitTitle,
                              chooseRuntime: { [weak self] in self?.chooseRuntime($0) },
                              chooseModel: { [weak self] value in self?.updateChoice { $0.model = value } },
                              chooseEffort: { [weak self] value in self?.updateChoice { $0.effort = value } },
                              choosePermissionMode: { [weak self] value in self?.updateChoice { $0.permissionMode = value } },
                              presentedNotice: noticeText,
                              editable: !closed && !submitting,
                              cancel: { [weak self] in self?.cancel() }, canCancel: !submitting,
                              retryAttachment: { [weak self] in self?.retryAttachment($0) },
                              recordedModelName: choices.runtimeID == source.contextRuntimeID && next?.model == nil ? source.recordedModel : nil)
    }
    private func chooseRuntime(_ runtime: String) {
        guard !closed, !submitting else { return }
        choices.runtimeID = runtime
        store.loadModelCatalog(runtimeID: runtime)
    }
    private func updateChoice(_ change: (inout TurnChoice) -> Void) {
        guard !closed, !submitting, let runtime = choices.runtimeID else { return }
        var choice = choices.choice(for: runtime)
        let previous = choice.model
        change(&choice)
        if previous != choice.model { choice.effort = nil }
        choices.choices[runtime] = choice
    }
    func send(in window: ConversationWindowModel) {
        if deliveryUnconfirmed, let nativeWindow = window.window {
            ToolUI.confirm(in: nativeWindow, title: L10n.text("发送结果未知"),
                           detail: L10n.text("请核对会话。原消息可能已发送，再次发送可能产生重复消息。"),
                           action: L10n.text("再次发送")) { [weak self, weak window] in
                if let self, let window { self.sendConfirmed(in: window) }
            }
        } else if !deliveryUnconfirmed {
            sendConfirmed(in: window)
        }
    }

    private func sendConfirmed(in window: ConversationWindowModel) {
        guard canSubmit, let revision = currentRevision else { return }
        failure = nil
        guard case .submit(let confirmed) = history.attempt(revision, placement: placement) else { return }
        let edit = MessageEdit(source: source, expectedRevision: confirmed, placement: placement,
                               draft: editor.savedDraft, choices: choices)
        submitting = true
        let sourceTab = window.conversationTabs.first { $0.editing === self }
        let sourceID = sourceTab?.id
        let sourceStore = sourceTab?.store
        let sourceScope = sourceStore?.projectionScope()
        let opening = ForkConversationOpening.preferred
        store.editMessage(edit, sourceProjection: { [weak sourceStore] result in
            guard let sourceStore, let sourceScope,
                  sourceStore.loadedAddress == edit.source.address,
                  sourceStore.generation == sourceScope.storeGeneration else { return }
            if result.snapshot == nil {
                sourceStore.requestProjectionResync()
            } else {
                sourceStore.applySnapshotResult(result, scope: sourceScope)
            }
        }) { [weak self, weak window] outcome in
            guard let self, !closed else { return }
            switch outcome {
            case .replaced:
                cancel()
            case .forked(let result):
                if let window, ConversationWindowModel.liveWindows.contains(where: { $0 === window }) {
                    window.openFork(adopting: result, device: source.address.device, from: sourceID, opening: opening)
                }
                cancel()
            case .historyChanged(let detail):
                recheckHistory(after: detail)
            case .failed(let detail):
                submitting = false
                deliveryUnconfirmed = false
                failure = L10n.diagnostic(detail)
            case .unconfirmed(let detail):
                submitting = false
                deliveryUnconfirmed = true
                failure = L10n.diagnostic(detail)
            }
        }
    }

    private func recheckHistory(after detail: String) {
        submitting = false
        failure = L10n.diagnostic(detail)
        history.beginRefresh(for: placement)
        store.refreshMessageEditingState(source.message.id) { [weak self] result in
            guard let self, !closed else { return }
            history.finishRefresh(result)
            if case .failed(let issue) = result {
                failure = L10n.diagnostic(detail) + "\n" + L10n.text("重新核对原会话失败：{value}", issue)
            }
            prepareHistoryConfirmation()
        }
    }
    func cancel() {
        guard !closed else { return }
        closed = true
        nativeEditor = nil
        placementObservation = nil
        quitEditObservations.removeAll()
        AuxiliaryWindows.shared.notifyQuitEditsChanged()
        attachments.close()
        tab.close()
        onClose()
    }
    func copyFailure() {
        guard let failure else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(failure, forType: .string)
    }
    func copyEdit() {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(editor.submission, forType: .string)
    }
    func recover(to source: ConversationTab, in window: ConversationWindowModel) {
        guard attachments.issue == nil else {
            failure = L10n.text("原附件尚未保留。请先重试、重新添加或移除不可用附件，再放回输入区。"); return
        }
        guard source.store.loadedAddress == self.source.address else {
            failure = L10n.text("原会话已切换，编辑内容仍保留在这里。"); return
        }
        let input = window.composer(for: source)
        guard input.submission.isEmpty, input.attachments.isEmpty, !input.isComposing,
              source.store.restoreMessageEditingChoices(choices) else {
            failure = L10n.text("当前输入区已有内容或尚未就绪，编辑内容仍保留在这里。"); return
        }
        input.fillIfEmpty(editor.submission, attachments: editor.attachments)
        cancel()
    }
}

#if VELUNE_DEV_CHECKS
extension MessageEditingSession {
    func setVisualCheckHistoryChanged() { previewHistoryChanged = true }
    func setVisualCheckSubmitting() { submitting = true }
    func setVisualCheckFailure(_ detail: String) { failure = detail }
}
#endif
