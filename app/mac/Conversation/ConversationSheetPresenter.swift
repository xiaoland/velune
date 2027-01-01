import AppKit
import Combine

@MainActor final class ConversationSheetPresenter {
    private enum Request: Equatable { case edit(UUID), queue(UUID), fork(String) }

    private let model: ConversationWindowModel
    private let tab: ConversationTab
    private weak var parent: NSWindow?
    private var endObserver: AnyCancellable?
    private var queued: QueuedMessageEditingSession?
    private var sheet: (request: Request, window: NSWindow)?
    private var floatingID: UUID?

    init(window: ConversationWindowModel, tab: ConversationTab) {
        model = window
        self.tab = tab
    }

    func attach(to window: NSWindow?) {
        guard parent !== window else { return }
        if let parent, let sheet, sheet.window.sheetParent === parent { parent.endSheet(sheet.window) }
        parent = window
        endObserver = window.map { parent in
            NotificationCenter.default.publisher(for: NSWindow.didEndSheetNotification, object: parent)
                .sink { [weak self] _ in
                    DispatchQueue.main.async { [weak self] in self?.refresh() }
                }
        }
        refresh()
    }

    func editQueued(_ session: QueuedMessageEditingSession) {
        guard queued == nil else { return }
        queued = session
        refresh()
    }

    private var request: Request? {
        if let editing = tab.editing, editing.presentation == .sheet { return .edit(editing.id) }
        if let queued { return .queue(queued.id) }
        if let fork = tab.forkMessageID { return .fork(fork) }
        return nil
    }

    func refresh() {
        guard let parent, NSApp.activationPolicy() != .prohibited else { return }
        let request = self.request
        if let sheet {
            if sheet.request != request { parent.endSheet(sheet.window) }
            return
        }

        if let editing = tab.editing, editing.presentation == .floating {
            if floatingID != editing.id {
                floatingID = editing.id
                tab.showFloatingMessageEditor(in: model)
            }
        } else {
            floatingID = nil
        }

        guard parent.attachedSheet == nil, let request else { return }
        switch request {
        case .edit:
            guard let editing = tab.editing else { return }
            let controller = editing.editorController(window: model, source: tab)
            controller.setFloating(false)
            present(controller, request: request, parent: parent)
            controller.focusEditor()
        case .queue:
            guard let queued else { return }
            let controller = QueuedMessageEditorController(session: queued, window: model, tab: tab, onClose: { [weak self] in
                self?.queued = nil
                self?.refresh()
            })
            present(controller, request: request, parent: parent)
            controller.focusEditor()
        case .fork(let id):
            let alert = NSAlert()
            alert.messageText = L10n.text("创建分叉会话？")
            alert.informativeText = L10n.text("新会话包含截至这一轮结束的内容。原会话和正在执行的工作会保留。")
            alert.addButton(withTitle: L10n.text("创建分叉"))
            alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
            sheet = (request, alert.window)
            alert.beginSheetModal(for: parent) { [weak self] response in
                guard let self else { return }
                if response == .alertFirstButtonReturn, tab.forkMessageID == id, tab.store.canFork {
                    let sourceID = tab.id
                    let store = tab.store
                    let opening = ForkConversationOpening.preferred
                    store.forkConversation(through: id) { [weak model] result in
                        model?.openFork(adopting: result, device: store.device, from: sourceID, opening: opening)
                    }
                }
                didEnd(request)
            }
        }
    }

    private func present(_ controller: NSViewController, request: Request, parent: NSWindow) {
        let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 560, height: 270),
                            styleMask: [.titled], backing: .buffered, defer: true)
        panel.isReleasedWhenClosed = false
        panel.isRestorable = false
        panel.contentViewController = controller
        let preferred = controller.preferredContentSize
        if preferred.width > 0 && preferred.height > 0 { panel.setContentSize(preferred) }
        else {
            let size = controller.view.fittingSize
            panel.setContentSize(NSSize(width: max(560, size.width), height: max(180, size.height)))
        }
        // Quit confirmation already covers unsaved message edits, so AppKit must not refuse quit for this sheet.
        if case .edit = request { panel.preventsApplicationTerminationWhenModal = false }
        sheet = (request, panel)
        parent.beginSheet(panel) { [weak self, weak panel] _ in
            panel?.contentViewController = nil
            self?.didEnd(request)
        }
    }

    private func didEnd(_ request: Request) {
        sheet = nil
        if self.request == request {
            switch request {
            case .edit(let id): tab.finishMessageEditing(id)
            case .queue: queued = nil
            case .fork: tab.forkMessageID = nil
            }
        }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            if case .edit = request, tab.editing == nil, parent != nil {
                model.composer(for: tab).focusWhenShown()
            }
            refresh()
        }
    }
}
