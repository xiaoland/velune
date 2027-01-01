import AppKit
import Combine

@MainActor final class MessageEditorViewController: NSViewController {
    private weak var session: MessageEditingSession?
    private weak var workspace: ConversationWindowModel?
    private weak var source: ConversationTab?
    private let composer: ComposerViewController
    private let titleLabel = NSTextField(labelWithString: L10n.text("编辑消息"))
    private let placement = NSPopUpButton()
    private let forkOnly = NSTextField(labelWithString: L10n.text("新会话（保留原会话）"))
    private let transfer = WorkspaceActionButton(symbol: "arrow.up.forward.square", label: L10n.text("移到浮动窗口"))
    private let notice = NSTextField(wrappingLabelWithString: "")
    private let detailsPopover = NSPopover()
    private lazy var details = NSButton(title: L10n.text("查看详情…"), target: self, action: #selector(showDetails))
    private lazy var copy = NSButton(title: L10n.text("拷贝修改"), target: self, action: #selector(copyEdit))
    private lazy var recover = NSButton(title: L10n.text("放回输入区"), target: self, action: #selector(recoverEdit))
    private var noticeRow: NSStackView?
    private var composerHeight: NSLayoutConstraint?
    private var changes = Set<AnyCancellable>()
    private var observedConversationID: String?
    private var floating: Bool

    init(session: MessageEditingSession, window: ConversationWindowModel, source: ConversationTab, floating: Bool = false) {
        self.session = session
        workspace = window
        self.source = source
        self.floating = floating
        composer = ComposerViewController(store: session.store, model: session.editor, layout: window,
            send: { [weak session, weak window, weak source] in
                if let owner = source.flatMap({ ConversationWindowModel.owning(tab: $0.id) }) ?? window {
                    session?.send(in: owner)
                }
            },
            steer: {}, submission: { [weak session] in
                session?.submission ?? .blocked
            }, resume: {},
            fillsHeight: floating, editingTarget: session.target, inputTab: session.tab)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        addChild(composer)
        let header = NSStackView(views: [titleLabel, NSView(), transfer, placement, forkOnly])
        header.edgeInsets = NSEdgeInsets(top: 0, left: 16, bottom: 0, right: 16)
        header.setHuggingPriority(.required, for: .vertical)
        forkOnly.textColor = .secondaryLabelColor
        transfer.perform = { [weak self] in
            guard let self, let source, let workspace = currentWorkspace else { return }
            source.changeMessageEditorPresentation(in: workspace)
        }
        placement.target = self
        placement.action = #selector(choosePlacement)
        placement.setAccessibilityLabel(L10n.text("继续方式"))
        placement.menu?.autoenablesItems = false
        placement.addItems(withTitles: [L10n.text("原会话（替换后续内容）"), L10n.text("新会话（保留原会话）")])
        notice.textColor = .secondaryLabelColor
        notice.isSelectable = true
        notice.setAccessibilityIdentifier("message-editor-notice")
        notice.preferredMaxLayoutWidth = MessageEditingPanel.minimumEditorSize.width - 32
        notice.cell?.truncatesLastVisibleLine = true
        notice.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        notice.setContentCompressionResistancePriority(.required, for: .vertical)
        details.bezelStyle = .inline
        details.controlSize = .small
        recover.toolTip = L10n.text("先核对会话结果；只放回空输入区，不会自动发送")
        let actions = NSStackView(views: [details, NSView(), copy, recover])
        let footer = NSStackView(views: [notice, actions])
        footer.orientation = .vertical
        footer.alignment = .leading
        actions.widthAnchor.constraint(equalTo: footer.widthAnchor, constant: -32).isActive = true
        footer.spacing = 6
        footer.edgeInsets = NSEdgeInsets(top: 0, left: 16, bottom: 12, right: 16)
        footer.setHuggingPriority(.required, for: .vertical)
        noticeRow = footer
        let stack = conversationStack([header, composer.view, footer], top: 16)
        stack.distribution = floating ? .fill : .gravityAreas
        view = stack
        composerHeight = composer.view.heightAnchor.constraint(equalToConstant: composer.preferredHeight)
        composer.onPreferredHeightChange = { [weak self] height in
            guard let self else { return }
            composerHeight?.constant = height
            DispatchQueue.main.async { [weak self] in self?.resizeEditor() }
        }
        composer.view.setContentHuggingPriority(.defaultLow, for: .vertical)
        guard let session else { return }
        Publishers.Merge3(session.objectWillChange, session.store.objectWillChange, session.editor.objectWillChange)
            .receive(on: RunLoop.main).sink { [weak self] _ in self?.refresh() }.store(in: &changes)
        AppearancePreferences.shared.$values.dropFirst()
            .receive(on: RunLoop.main).sink { [weak self] _ in self?.refresh() }.store(in: &changes)
        session.start()
        refresh()
    }

    func setFloating(_ floating: Bool) {
        self.floating = floating
        composer.setFillsHeight(floating)
        if let stack = viewIfLoaded as? NSStackView {
            stack.distribution = floating ? .fill : .gravityAreas
            refresh()
        }
    }

    func focusEditor() {
        let editor = composer.editor.textView
        editor.window?.makeFirstResponder(editor)
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        let width = view.bounds.width - 32
        guard width > 0, width != notice.preferredMaxLayoutWidth else { return }
        notice.preferredMaxLayoutWidth = width
        DispatchQueue.main.async { [weak self] in self?.resizeEditor() }
    }

    override func viewWillDisappear() {
        detailsPopover.close()
        super.viewWillDisappear()
    }

    private func refresh() {
        guard let session else { return }
        if observedConversationID != session.store.loadedConversationID {
            observedConversationID = session.store.loadedConversationID
            session.loadTargetCatalog()
        }
        let appearance = AppearancePreferences.shared.values
        titleLabel.font = appearance.uiFont(size: 13, weight: .semibold)
        forkOnly.font = appearance.uiFont(size: 12)
        notice.font = appearance.uiFont(size: 12)
        titleLabel.isHidden = floating
        transfer.setSymbol(floating ? "rectangle.inset.filled" : "arrow.up.forward.square",
                           label: floating ? L10n.text("移回会话窗口") : L10n.text("移到浮动窗口"))
        placement.isHidden = !session.needsPlacement
        forkOnly.isHidden = session.needsPlacement
        placement.isEnabled = !session.submitting
        placement.item(at: 0)?.title = session.inPlaceAvailable ? L10n.text("原会话（替换后续内容）") : L10n.text("原会话（当前不可替换）")
        placement.item(at: 0)?.isEnabled = session.inPlaceAvailable
        placement.selectItem(at: session.placement == .inPlace ? 0 : 1)
        placement.synchronizeTitleAndSelectedItem()
        let message = session.noticeText
        let fullText = session.noticeHelp
        if fullText != notice.toolTip { detailsPopover.close() }
        let summary = message?.split(maxSplits: 1, whereSeparator: \.isNewline).first.map(String.init) ?? ""
        if notice.stringValue != summary { notice.stringValue = summary }
        notice.toolTip = fullText
        details.isHidden = session.failure == nil && fullText == summary
        notice.maximumNumberOfLines = details.isHidden ? 0 : 3
        notice.menu = session.failure.map { _ in
            let menu = NSMenu.workspace()
            menu.command(L10n.text("拷贝错误详情")) { [weak session] in session?.copyFailure() }
            return menu
        }
        noticeRow?.isHidden = message == nil
        recover.isHidden = session.failure == nil || session.store.editability(of: session.source.message.id) != nil
        composer.update(model: session.editor, editingTarget: session.target)
        composerHeight?.isActive = !floating
        resizeEditor()
    }

    private func resizeEditor() {
        guard let window = view.window else { return }
        if floating, let stack = view as? NSStackView {
            // 短窗也要留出输入一行、换行后的执行栏和恢复操作。长草稿由输入框自己滚动。
            let controls = stack.arrangedSubviews.filter { !$0.isHidden && $0 !== composer.view }
            let height = controls.reduce(stack.edgeInsets.top + composer.minimumHeight) { $0 + $1.fittingSize.height }
            var minimum = MessageEditingPanel.minimumEditorSize
            minimum.height = max(minimum.height, ceil(height))
            if window.contentMinSize != minimum { window.contentMinSize = minimum }
            if view.bounds.height < minimum.height {
                window.setContentSize(NSSize(width: view.bounds.width, height: minimum.height))
            }
            return
        }
        guard window.sheetParent != nil else { return }
        let size = NSSize(width: view.bounds.width, height: view.fittingSize.height)
        if size.height > 0, abs(size.height - view.bounds.height) > 1 { window.setContentSize(size) }
    }
    @objc private func showDetails() {
        guard view.window?.isVisible == true, let message = session?.noticeHelp else { return }
        detailsPopover.showFailure(message, from: details)
    }
    @objc private func choosePlacement() { session?.choosePlacement(placement.indexOfSelectedItem == 0 ? .inPlace : .fork) }
    @objc private func copyEdit() { session?.copyEdit() }
    private var currentWorkspace: ConversationWindowModel? {
        source.flatMap { ConversationWindowModel.owning(tab: $0.id) } ?? workspace
    }
    @objc private func recoverEdit() {
        guard let source, let workspace = currentWorkspace else { return }
        session?.recover(to: source, in: workspace)
    }
}

@MainActor func conversationStack(_ views: [NSView], top: CGFloat = 0, padding: CGFloat = 0, spacing: CGFloat = 0) -> NSStackView {
    let stack = NSStackView(views: views)
    stack.orientation = .vertical
    stack.alignment = .leading
    stack.spacing = spacing
    stack.edgeInsets = NSEdgeInsets(top: top + padding, left: padding, bottom: padding, right: padding)
    for child in views {
        let width = child.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -2 * padding)
        width.priority = .defaultHigh
        width.isActive = true
    }
    return stack
}
