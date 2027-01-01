import AppKit
import VeluneBindings

@MainActor final class ConversationRenameController: NSViewController {
    private let store: ConversationStore
    private let conversation: Conversation
    private let dismiss: () -> Void
    private var observation: ToolObservation?
    private lazy var titleField = ToolField(conversation.title, placeholder: L10n.text("会话名称")) { [weak self] _ in self?.validate() }
    private lazy var renameButton = ToolButton(L10n.text("重命名"), key: "\r") { [weak self] in self?.rename() }

    init(store: ConversationStore, conversation: Conversation, dismiss: @escaping () -> Void) {
        self.store = store
        self.conversation = conversation
        self.dismiss = dismiss
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = NSSize(width: 360, height: 130)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        titleField.target = self
        titleField.action = #selector(rename)
        titleField.setAccessibilityLabel(L10n.text("会话名称"))
        let footer = ToolUI.row(NSView(), ToolButton(L10n.text("取消"), key: "\u{1b}", perform: dismiss), renameButton)
        let stack = ToolUI.column([ToolUI.heading(L10n.text("重命名会话")), titleField, footer], spacing: 11)
        ToolUI.pin(stack, in: view, inset: 18)
        ToolUI.width(titleField, in: stack)
        ToolUI.width(footer, in: stack)
        let changes = ToolObservation { [weak self] in self?.validate() }
        changes.watch(store)
        observation = changes
        validate()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        view.window?.initialFirstResponder = titleField
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        view.window?.makeFirstResponder(titleField)
        titleField.selectText(nil)
    }

    private var proposedTitle: String { titleField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) }
    private func validate() { renameButton.isEnabled = store.canManageConversations && !proposedTitle.isEmpty }

    @objc private func rename() {
        guard store.canManageConversations, !proposedTitle.isEmpty else { return }
        store.renameConversation(conversation, title: proposedTitle, onSubmitted: dismiss)
    }
}
