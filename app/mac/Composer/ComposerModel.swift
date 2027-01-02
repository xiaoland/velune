import AppKit
import Combine
import VeluneBindings

struct SavedComposerDraft: Codable, Equatable {
    var text: String
    var attachments: [URL]
}

enum ComposerInputPolicy { case draft, messageEdit }

@MainActor final class ComposerModel: ObservableObject {
    let id: UUID
    init(id: UUID = UUID()) { self.id = id }
    @Published private(set) var isEmpty = true
    var isFocused: Bool {
        guard let textView else { return false }
        return textView.window?.firstResponder === textView
    }
    @Published private(set) var attachments: [URL] = [] {
        didSet {
            guard attachments != oldValue else { return }
            refreshMenuAttachmentIssue()
            draftChanged()
        }
    }
    private var menuAttachmentCheck: Task<Void, Never>?
    @Published private(set) var menuAttachmentIssue: String?
    private(set) var localAttachmentDeliveryIssue: String?
    var attachmentCheckPending: Bool { menuAttachmentCheck != nil }

    private func refreshMenuAttachmentIssue() {
        menuAttachmentCheck?.cancel()
        menuAttachmentCheck = nil
        localAttachmentDeliveryIssue = nil
        menuAttachmentIssue = attachments.isEmpty ? nil : L10n.text("正在检查附件")
        guard !attachments.isEmpty else { return }
        menuAttachmentCheck = Task { [weak self, urls = attachments] in
            let (delivery, missing) = await Task.detached(priority: .utility) { () -> (String?, Bool) in
                var missing = false
                for url in urls {
                    if let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize,
                       let issue = composerAttachmentSizeIssue(bytes: UInt64(size)) {
                        return (L10n.text("{0}：{1}", url.lastPathComponent, L10n.diagnostic(issue)), missing)
                    }
                    missing = missing || !FileManager.default.isReadableFile(atPath: url.path)
                }
                return (nil, missing)
            }.value
            guard !Task.isCancelled else { return }
            self?.menuAttachmentCheck = nil
            self?.localAttachmentDeliveryIssue = delivery
            self?.menuAttachmentIssue = delivery ?? (missing ? L10n.text("附件不可用，点击附件重试或移除") : nil)
        }
    }
    private(set) weak var textView: ComposerTextView?
    private var pendingFocus: ((ComposerTextView) -> Bool)?
    /// True while a user-initiated focus request waits for the text view to mount.
    var awaitsFocus: Bool { pendingFocus != nil }
    let draftChanges = PassthroughSubject<Void, Never>()
    private(set) var revision: UInt64 = 0
    var hasUnfinishedInput: Bool { !text.isEmpty || !attachments.isEmpty || undo.canUndo }
    private var selection = NSRange(location: 0, length: 0)
    private var scrollOrigin = NSPoint.zero
    private var changingDraft = false
    private var changedDraft = false
    private func draftChanged(publishEdit: Bool = true) {
        if changingDraft { changedDraft = true; return }
        revision &+= 1
        if publishEdit { draftChanges.send() }
        objectWillChange.send()
    }
    private func changeDraft(publishEdit: Bool = true, _ edit: () -> Void) {
        changingDraft = true
        edit()
        changingDraft = false
        if changedDraft { changedDraft = false; draftChanged(publishEdit: publishEdit) }
    }
    private(set) var text = "" {
        didSet {
            if text != oldValue {
                completionDismissed = false
                draftChanged()
            }
        }
    }
    private let undo = UndoManager()
    private(set) weak var store: ConversationStore?
    private var inputPolicy = ComposerInputPolicy.draft
    var inputEditable: Bool { inputPolicy == .messageEdit ? store?.isShuttingDown != true : store?.draftEditable != false }
    var allowsAttachments: Bool { store?.isSideChat != true && inputEditable }
    @Published var completion: ComposerCompletion? {
        didSet {
            if inputPolicy == .messageEdit, completion?.kind == .command { completion = nil }
            if completion != oldValue { showCompletion() }
        }
    }
    private let completionPanel = ComposerCompletionPanel()
    var completionDismissed = false
    typealias SlashDispatch = (_ consumeToken: @escaping () -> Void) -> Void
    var resolveSlash: ((ShortcutCommand) -> SlashDispatch?)?
    @Published var queueEditRequest: QueuedMessage?

    var submission: String { text }
    var savedDraft: SavedComposerDraft { SavedComposerDraft(text: text, attachments: attachments) }
    func restoreSavedDraft(_ saved: SavedComposerDraft?) {
        guard let saved else { return }
        changeDraft {
            replace(with: saved.text)
            setAttachments(saved.attachments)
        }
    }
    func registerNavigationUndo(_ draft: SavedComposerDraft, choices: ComposerTargetChoices?, context: String, client: ComposerInputClient, currentChoices: @escaping () -> ComposerTargetChoices?) {
        undo.registerUndo(withTarget: self) { model in
            let current = currentChoices() ?? client.targetChoices(for: context)
            model.registerNavigationUndo(model.savedDraft, choices: current, context: context, client: client, currentChoices: currentChoices)
            model.restoreSavedDraft(draft)
            if let choices { client.saveTarget(context, choices: choices, userEdit: true) }
        }
        undo.setActionName(L10n.text("切换输入"))
    }
    func receiveDraft(_ saved: SavedComposerDraft) {
        if saved.text != text { undo.removeAllActions() }
        changeDraft(publishEdit: false) {
            replace(with: saved.text)
            setAttachments(saved.attachments)
        }
    }
    @Published private(set) var isComposing = false
    func updateComposition() {
        let value = textView?.hasMarkedText() ?? false
        if isComposing != value { isComposing = value }
    }

    func attach(_ store: ConversationStore, policy: ComposerInputPolicy = .draft) {
        self.store = store
        inputPolicy = policy
    }

    @discardableResult func addAttachments(_ urls: [URL]) -> Bool {
        guard allowsAttachments else { return false }
        let files = urls.map(\.standardizedFileURL).filter { url in
            var directory: ObjCBool = false
            return url.isFileURL && FileManager.default.fileExists(atPath: url.path, isDirectory: &directory) && !directory.boolValue
        }
        let added = files.reduce(into: attachments) { list, url in if !list.contains(url) { list.append(url) } }
        guard added != attachments else { return false }
        setAttachments(added)
        return true
    }

    func removeAttachment(_ url: URL) { guard inputEditable else { return }; setAttachments(attachments.filter { $0 != url }) }

    func chooseAttachments() {
        guard NSApp.activationPolicy() != .prohibited else { return }
        let panel = NSOpenPanel()
        panel.title = L10n.text("添加附件")
        panel.canChooseFiles = true; panel.canChooseDirectories = false; panel.allowsMultipleSelection = true
        if panel.runModal() == .OK { addAttachments(panel.urls) }
        focus()
    }

    func takeLastQueued() -> Bool {
        guard inputPolicy == .draft, let store, let last = store.followUp.queue.last else { return false }
        guard last.actions.edit.enabled else { return false }
        queueEditRequest = last
        return true
    }

    func attachPastedImage(_ data: Data) {
        guard let store, allowsAttachments else { return }
        let work = ProblemWork.beforeSynchronousOperation(transport: store.transport)
        do {
            let directory = store.attachmentsDirectory
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let url = directory.appendingPathComponent(L10n.text("粘贴的图片 {0} {1}.png", Date().formatted(.iso8601.year().month().day().time(includingFractionalSeconds: false).timeSeparator(.omitted).dateTimeSeparator(.space)), UUID().uuidString.prefix(4)))
            try data.write(to: url, options: .withoutOverwriting)
            addAttachments([url])
        } catch {
            store.recordProblem(error, source: L10n.text("粘贴图片"), work: work)
        }
    }

    private func setAttachments(_ value: [URL]) {
        guard attachments != value else { return }
        attachments = value
    }

    func fillIfEmpty(_ text: String, attachments: [URL]) {
        guard isEmpty, self.attachments.isEmpty else { return }
        restoreSavedDraft(.init(text: text, attachments: attachments))
    }

    /// A receipt can only consume the draft it captured, and only undo its own clear.
    @MainActor final class CapturedDraft {
        let model: ComposerModel
        let draft: SavedComposerDraft
        private let revision: UInt64
        private var clearedRevision: UInt64?

        fileprivate init(_ model: ComposerModel) {
            self.model = model
            draft = model.savedDraft
            revision = model.revision
        }

        var isCurrent: Bool { model.revision == revision && model.savedDraft == draft }

        func clearIfUnchanged() {
            guard isCurrent else { return }
            model.undo.removeAllActions()
            model.changeDraft {
                model.setAttachments([])
                model.replace(with: "")
            }
            clearedRevision = model.revision
        }

        @discardableResult func restoreIfUnchanged() -> Bool {
            guard model.revision == clearedRevision, model.text.isEmpty, model.attachments.isEmpty else { return false }
            clearedRevision = nil
            model.restoreSavedDraft(draft)
            return true
        }
    }

    func captureDraft() -> CapturedDraft { CapturedDraft(self) }

    func focus() {
        guard let textView, let window = textView.window else { return }
        window.makeFirstResponder(textView)
    }

    func focusWhenShown(replacing previous: ComposerTextView? = nil) {
        if let textView, textView !== previous, textView.window != nil {
            pendingFocus = nil
            focus()
        } else {
            pendingFocus = { [weak previous] view in view !== previous }
        }
    }

    func shown(_ view: ComposerTextView) {
        guard view === textView, pendingFocus?(view) == true, let window = view.window else { return }
        pendingFocus = nil
        // 挂载尚未结束。若期间用户已转往其他控件，放弃这次请求。
        let original = window.focusedControl
        DispatchQueue.main.async { [weak self, weak view, weak window, weak original] in
            guard let self, let view, let window, view === textView, view.window === window,
                  window.focusedControl === original else { return }
            window.makeFirstResponder(view)
        }
    }

    func undoManager(for view: NSTextView) -> UndoManager? {
        undo
    }

    private func showCompletion() {
        completionPanel.show(completion, anchor: textView?.enclosingScrollView) { [weak self] index in self?.acceptCompletion(at: index) }
    }

    func repositionCompletion() { completionPanel.place() }

    func edited(_ value: String) {
        text = value
        updateEmpty()
        updateCompletion()
    }

    func attach(_ view: ComposerTextView) {
        guard textView !== view else { return }
        if let previous = textView, previous.string == text {
            selection = previous.selectedRange()
            scrollOrigin = previous.enclosingScrollView?.contentView.bounds.origin ?? .zero
        }
        textView = view
        if view.string != text { view.replace(text) }
        view.setSelectedRange(NSRange(location: min(selection.location, (text as NSString).length), length: min(selection.length, max(0, (text as NSString).length - selection.location))))
        view.enclosingScrollView?.contentView.scroll(to: scrollOrigin)
    }

    func detach(_ view: ComposerTextView) {
        guard textView === view else { return }
        selection = view.selectedRange()
        scrollOrigin = view.enclosingScrollView?.contentView.bounds.origin ?? .zero
        textView = nil
        setCompletion(nil)
    }

    private func replace(with value: String) {
        guard value != text else { return }
        text = value
        updateEmpty()
        textView?.replace(value)
        updateCompletion()
    }

    private func updateEmpty() {
        let empty = text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        if isEmpty != empty { isEmpty = empty }
    }
}
