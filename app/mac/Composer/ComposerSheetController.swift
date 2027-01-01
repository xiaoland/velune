import AppKit
import Combine
import VeluneBindings

@MainActor final class ComposerSheetController: NSViewController {
    private let window: ConversationWindowModel
    private let tab: ConversationTab
    private let composer: ComposerViewController
    private let titleLabel = NSTextField(labelWithString: "")
    private let notice = NSTextField(wrappingLabelWithString: "")
    private var subscriptions = Set<AnyCancellable>()
    private var composerHeight: NSLayoutConstraint?
    private var refreshScheduled = false

    init(window: ConversationWindowModel, tab: ConversationTab) {
        self.window = window
        self.tab = tab
        composer = ComposerViewController(store: tab.store, model: window.composer(for: tab), layout: window,
            send: { [weak window, weak tab] in if let tab { window?.composerContext(for: tab).send() } },
            steer: { [weak window, weak tab] in if let tab { window?.composerContext(for: tab).steer() } },
            submission: { [weak window, weak tab] in
                guard let window, let tab else {
                    return .blocked
                }
                return window.composerContext(for: tab).submission()
            },
            resume: { [weak window, weak tab] in if let tab { window?.composerContext(for: tab).resume() } },
            inputTab: tab)
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override func loadView() {
        view = NSView()
        addChild(composer)
        let input = composer.view
        input.translatesAutoresizingMaskIntoConstraints = false
        let open = ComposerButton(L10n.text("打开会话"))
        open.perform = { [weak window] in window?.openComposerSheetConversation() }
        let cancel = ComposerButton(L10n.text("取消"))
        cancel.keyEquivalent = "\u{1b}"
        cancel.perform = { [weak window] in window?.closeComposerSheet() }
        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        titleLabel.font = AppearancePreferences.shared.values.uiFont(size: 14, weight: .semibold)
        notice.textColor = .secondaryLabelColor
        notice.preferredMaxLayoutWidth = 528
        let header = NSStackView(views: [titleLabel, open])
        header.alignment = .centerY
        let footer = NSStackView(views: [NSView(), cancel])
        footer.alignment = .centerY
        let stack = NSStackView(views: [header, notice, input, footer])
        stack.orientation = .vertical
        stack.alignment = .leading
        for row in [header, input, footer] { ToolUI.width(row, in: stack) }
        stack.spacing = 6
        stack.detachesHiddenViews = true
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let height = input.heightAnchor.constraint(equalToConstant: composer.preferredHeight)
        composerHeight = height
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: view.topAnchor, constant: 16),
            stack.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -16),
            stack.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 16),
            stack.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -16),
            view.widthAnchor.constraint(equalToConstant: 560),
            height
        ])
        composer.onPreferredHeightChange = { [weak self] value in
            guard let self else { return }
            composerHeight?.constant = value
            scheduleRefresh()
        }
        tab.store.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        window.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        tab.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        tab.store.$acceptedSubmissions.dropFirst().sink { [weak window, weak tab] _ in
            DispatchQueue.main.async {
                guard let tab, window?.composerSheetTab === tab else { return }
                window?.closeComposerSheet()
            }
        }.store(in: &subscriptions)
        refresh()
    }

    private func scheduleRefresh() {
        guard !refreshScheduled else { return }
        refreshScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            refreshScheduled = false
            refresh()
        }
    }

    private func refresh() {
        titleLabel.stringValue = tab.title
        titleLabel.toolTip = tab.title
        let model = window.composer(for: tab)
        if composer.model !== model { composer.update(model: model) }
        let opening = tab.store.isOpeningConversation
        let pending = tab.store.pendingInteractions.contains {
            if case .asyncUserInput = $0.kind { return false }
            return true
        }
        notice.stringValue = opening ? L10n.text("正在加载会话…") : pending ? L10n.text("此会话有待处理的请求，打开会话处理后才能发送。") : ""
        notice.isHidden = notice.stringValue.isEmpty
        composer.setInteractionEnabled(!opening)
        resizeSheet()
    }

    private func resizeSheet() {
        guard let sheet = view.window, sheet.sheetParent != nil else { return }
        let size = view.fittingSize
        if size.height > 0, abs(sheet.contentLayoutRect.height - size.height) > 1 {
            sheet.setContentSize(size)
        }
    }
}
