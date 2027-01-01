import AppKit
import Combine

@MainActor final class QueuedMessageEditorController: NSViewController {
    private let session: QueuedMessageEditingSession
    private let composer: ComposerViewController
    private let onClose: () -> Void
    private let notice = NSTextField(wrappingLabelWithString: "")
    private lazy var restore = ConversationActionButton(L10n.text("恢复原配置")) { [weak self] in self?.session.restoreOriginalConfiguration() }
    private var observation: AnyCancellable?
    private var footer: NSStackView?
    private var composerHeight: NSLayoutConstraint?

    init(session: QueuedMessageEditingSession, window: ConversationWindowModel, tab: ConversationTab, onClose: @escaping () -> Void = {}) {
        self.session = session
        self.onClose = onClose
        composer = ComposerViewController(store: session.store, model: session.editor, layout: window,
            send: { [weak session] in session?.save(onSaved: onClose) }, steer: {},
            submission: {
                ComposerContext(tab: tab, model: session.editor, editingTarget: session.target).submission()
            }, resume: {}, editorMinimumHeight: 76, editingTarget: session.target(cancel: onClose), inputTab: tab)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        addChild(composer)
        let title = NSTextField(labelWithString: L10n.text("编辑排队消息"))
        title.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
        let heading = NSStackView(views: [title, NSView()])
        heading.edgeInsets = NSEdgeInsets(top: 0, left: 16, bottom: 0, right: 16)
        notice.textColor = .secondaryLabelColor
        notice.isSelectable = true
        notice.maximumNumberOfLines = 3
        notice.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let footer = NSStackView(views: [notice, restore])
        footer.edgeInsets = NSEdgeInsets(top: 0, left: 16, bottom: 14, right: 16)
        self.footer = footer
        view = conversationStack([heading, composer.view, footer], top: 16)
        composerHeight = composer.view.heightAnchor.constraint(equalToConstant: composer.preferredHeight)
        composerHeight?.isActive = true
        composer.onPreferredHeightChange = { [weak self] height in
            guard let self else { return }
            composerHeight?.constant = height
            DispatchQueue.main.async { [weak self] in self?.resizeSheet() }
        }
        observation = Publishers.Merge3(session.objectWillChange, session.store.objectWillChange, session.editor.objectWillChange)
            .receive(on: RunLoop.main).sink { [weak self] _ in self?.refresh() }
        session.loadCatalog()
        refresh()
    }

    func focusEditor() {
        let editor = composer.editor.textView
        editor.window?.makeFirstResponder(editor)
    }

    private func refresh() {
        let status = session.failure ?? session.issue ?? (session.executionLocked ? L10n.text("执行配置已用于准备上下文，仍可修改正文和附件。") : nil)
        notice.stringValue = status ?? ""
        notice.toolTip = status
        restore.isHidden = !session.needsOriginalConfiguration
        footer?.isHidden = status == nil
        composer.update(model: session.editor, editingTarget: session.target(cancel: onClose))
        resizeSheet()
    }

    private func resizeSheet() {
        guard let window = view.window, window.sheetParent != nil else { return }
        let size = NSSize(width: view.bounds.width, height: view.fittingSize.height)
        if size.height > 0, abs(size.height - view.bounds.height) > 1 { window.setContentSize(size) }
    }
}
