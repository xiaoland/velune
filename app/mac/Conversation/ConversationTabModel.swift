import AppKit
import Combine
import VeluneBindings

@MainActor class EditorTab: ObservableObject, Identifiable {
    let id: UUID
    init(id: UUID = UUID()) { self.id = id }
    var title: String { fatalError("An editor supplies its title") }
    var link: URL? { nil }
    func activate() {}
    func close() {}
}

@MainActor final class ConversationTab: EditorTab {
    let store: ConversationStore
    var composer = ComposerModel()
    @Published var scrollRequest: UInt64 = 0
    @Published var outlineCollapsed = false
    @Published var outlineNavigation: TranscriptJump?
    let find = TranscriptFind()
    @Published var editing: MessageEditingSession?
    @Published var continuationPreparation: ContinuationPreparationSession? {
        didSet { store.objectWillChange.send() }
    }
    var messageEditingPanel: MessageEditingPanel?
    @Published private(set) var interactionFocusRequested: Date?
    func focusTranscript() { reading.table.focusFromKeyboard() }
    func focusInteraction() { interactionFocusRequested = Date() }
    func takeInteractionFocusRequest() -> Bool {
        guard let requested = interactionFocusRequested else { return false }
        interactionFocusRequested = nil
        return Date().timeIntervalSince(requested) < 5
    }
    let reading = TranscriptReading()
    var sideChatParentID: UUID?
    var canOpenSideChat: Bool { store.sideChatTarget != nil }
    var isBlank: Bool {
        guard !store.isSideChat else { return false }
        let destination = store.reachingConversationID ?? store.selectedConversationID ?? store.loadedConversationID
        return store.isUnsentConversation || destination == nil || destination.map(ConversationStore.isDraftConversation) == true
    }

    override func close() {
        restoredTitleObservation?.cancel()
        continuationPreparation?.close()
        continuationPreparation = nil
        finishMessageEditing(); store.close()
    }
    private var pendingStart: (() -> Void)?
    private var restoredTitleObservation: Task<Void, Never>?
    private enum RestoredTitle: Equatable {
        case saved(String?)
        case resolved(String)
        case unavailable
    }
    private var restoredConversationID: String?
    @Published private var restoredTitle: RestoredTitle?

    deinit { restoredTitleObservation?.cancel() }

    init(id: UUID = UUID(), activeStore store: ConversationStore) {
        self.store = store
        super.init(id: id)
        reading.table.observeFind(find)
    }

    convenience init(id: UUID = UUID(), store: ConversationStore, start: ConversationStore.Start) {
        self.init(id: id, activeStore: store)
        if case .restoreDraft(let draft) = start { store.pendingWindowDraft = draft }
        // 后台标签也要能被导航命中，正文等激活后再读取。
        if case .open(let conversationID) = start, !ConversationStore.isDraftConversation(conversationID) {
            store.noteRestoredConversation(conversationID)
        }
        pendingStart = { store.start(start) }
    }

    convenience init(sideChat target: SideChatTarget) {
        let store = ConversationStore(sideChat: target)
        self.init(activeStore: store)
        pendingStart = { store.startSideChat() }
    }

    override func activate() {
        guard let start = pendingStart else { return }
        pendingStart = nil
        start()
    }

    @Published var forkMessageID: String?

    func goBack() {
        reading.table.restoring = store.navigation.back
        store.goBack()
    }
    func goForward() {
        reading.table.restoring = store.navigation.forward
        store.goForward()
    }

    func beginFind() {
        outlineCollapsed = false
        find.isShown = true
        find.focusRequest &+= 1
    }

    func navigate(to id: String) {
        outlineNavigation = TranscriptJump(id: id, token: (outlineNavigation?.token ?? 0) &+ 1)
    }

    func edit(messageID: String) {
        guard editing == nil else { messageEditingPanel?.showFromUserAction(); return }
        store.prepareMessageEditing(messageID) { [weak self] source in self?.openMessageEditor(source) }
    }

    private func openMessageEditor(_ source: MessageEdit.Source) {
        guard editing == nil else { return }
        let session = MessageEditingSession(source: source)
        let identity = session.id
        session.onClose = { [weak self] in self?.finishMessageEditing(identity) }
        editing = session
        session.start()
    }

    func finishMessageEditing(_ identity: UUID? = nil) {
        guard let session = editing, identity == nil || session.id == identity else { return }
        editing = nil
        session.cancel()
        let panel = messageEditingPanel
        messageEditingPanel = nil
        panel?.closeEditor()
    }

    func changeMessageEditorPresentation(in window: ConversationWindowModel) {
        guard let editing else { return }
        objectWillChange.send()
        let destination: MessageEditPresentation = editing.presentation == .sheet ? .floating : .sheet
        if destination == .sheet {
            window.selectTab(id)
            let panel = messageEditingPanel
            messageEditingPanel = nil
            panel?.closeForTransfer()
        }
        editing.setPresentation(destination)
    }

    func showFloatingMessageEditor(in window: ConversationWindowModel) {
        guard let editing, editing.presentation == .floating else { return }
        if messageEditingPanel == nil { messageEditingPanel = MessageEditingPanel(session: editing, window: window, source: self) }
        messageEditingPanel?.showFromUserAction()
    }

    override var link: URL? {
        guard let id = store.loadedConversationID, !store.isSideChat, !store.isUnsentConversation,
              let runtime = store.conversation(id: id)?.runtimeID ?? store.projectionRuntimeID else { return nil }
        return ConversationLink.url(runtimeID: runtime, conversationID: id)
    }

    func restoreTitle(for conversationID: String, savedTitle: String?) {
        restoredConversationID = conversationID
        restoredTitle = .saved(savedTitle)
        let device = store.device
        guard let transport = device.transport else { return }
        let changes = device.conversationDirectoryChanges()
        restoredTitleObservation = Task { [weak self] in
            for await _ in changes {
                guard !Task.isCancelled, self?.needsRestoredTitle(conversationID) == true else { return }
                do {
                    let summary = try await withCheckedThrowingContinuation { continuation in
                        device.performOnQueue {
                            continuation.resume(with: Result { try transport.findConversation(conversationID) })
                        }
                    }
                    guard !Task.isCancelled, let self, needsRestoredTitle(conversationID) else { return }
                    let title = summary.map { RestoredTitle.resolved(BindingMapping.conversation($0.conversation).title) } ?? .unavailable
                    if title != restoredTitle { restoredTitle = title }
                } catch {
                    // A failed source read leaves the last known title intact.
                }
            }
        }
    }

    private func needsRestoredTitle(_ id: String) -> Bool {
        !store.isShuttingDown && store.selectedConversationID == id && store.loadedConversationID != id
    }

    private func titleUnavailable(for id: String) -> Bool {
        store.device.directory.deletedIDs.contains(id)
            || (restoredConversationID == id && restoredTitle == .unavailable && store.loadedConversationID != id)
    }

    func knownTitle(for id: String) -> String? {
        guard store.selectedConversationID == id, !titleUnavailable(for: id) else { return nil }
        if restoredConversationID == id, store.loadedConversationID != id {
            switch restoredTitle {
            case .resolved(let title): return title
            case .saved(let title): return store.selectedConversationTitle ?? title
            default: break
            }
        }
        return store.selectedConversationTitle
    }

    override var title: String {
        if let context = store.sideChatContext { return store.selectedConversationTitle ?? L10n.text("侧聊：{value}", context.title) }
        if let id = store.selectedConversationID {
            if titleUnavailable(for: id) { return L10n.text("会话已不可用") }
            if let title = knownTitle(for: id) { return title }
        }
        if let id = store.reachingConversationID { return store.conversation(id: id)?.title ?? L10n.text("正在打开…") }
        return store.selectedConversationID == nil ? L10n.text("新会话") : L10n.text("会话")
    }
}
