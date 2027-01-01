import AppKit
import Combine

@MainActor final class ConversationSheetController: NSViewController {
    private let model: ConversationWindowModel
    private let tab: ConversationTab
    private let detail: ConversationDetailViewController
    private let titleLabel = NSTextField(labelWithString: "")
    private var titleWatch: AnyCancellable?

    init(window: ConversationWindowModel, tab: ConversationTab) {
        model = window
        self.tab = tab
        detail = ConversationDetailViewController(window: window, tab: tab, inSheet: true)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        titleLabel.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let close = NSButton(title: L10n.text("完成"), target: self, action: #selector(closeSheet))
        if !model.isSheetPreview { close.keyEquivalent = "\u{1b}" }
        let header = NSStackView(views: [
            titleLabel, NSView(),
            NSButton(title: L10n.text("在标签页中打开"), target: self, action: #selector(moveToTab)),
            NSButton(title: L10n.text("在新窗口中打开"), target: self, action: #selector(moveToWindow)),
            close,
        ])
        header.alignment = .centerY
        header.spacing = 8
        header.edgeInsets = NSEdgeInsets(top: 10, left: 16, bottom: 10, right: 16)
        addChild(detail)
        let separator = NSBox()
        separator.boxType = .separator
        let root = ConversationSheetContentView()
        if model.isSheetPreview { root.readingTable = tab.reading.table }
        let body = detail.view
        for child in [header, separator, body] as [NSView] {
            child.translatesAutoresizingMaskIntoConstraints = false
            root.addSubview(child)
            NSLayoutConstraint.activate([
                child.leadingAnchor.constraint(equalTo: root.leadingAnchor),
                child.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            ])
        }
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: root.topAnchor),
            separator.topAnchor.constraint(equalTo: header.bottomAnchor),
            body.topAnchor.constraint(equalTo: separator.bottomAnchor),
            body.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
        view = root
        preferredContentSize = model.sheetSize
        titleLabel.stringValue = tab.title
        titleWatch = tab.store.objectWillChange.sink { [weak self] in
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                titleLabel.stringValue = tab.title
            }
        }
    }

    @objc private func moveToTab() { model.moveSheetToTab() }
    @objc private func moveToWindow() { model.moveSheetToNewWindow() }
    @objc func closeSheet() { model.closeSheet() }
}

private final class ConversationSheetContentView: NSView {
    weak var readingTable: TranscriptTableController?
    override var acceptsFirstResponder: Bool { true }

    override func keyDown(with event: NSEvent) {
        guard let readingTable, event.isBareKey(event.keyCode) else { return super.keyDown(with: event) }
        if event.keyCode == 48 { readingTable.focusFromKeyboard() }
        else if !readingTable.scrollPreview(withKeyCode: event.keyCode) { super.keyDown(with: event) }
    }
}

@MainActor final class ConversationPreviewPanel: NSPanel {
    var permitsKeyWindow = true
    override var canBecomeKey: Bool { permitsKeyWindow && super.canBecomeKey }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.isBareKey(53), (firstResponder as? NSTextView)?.hasMarkedText() != true {
            dismissPreview(with: event)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    override func sendEvent(_ event: NSEvent) {
        let editor = firstResponder as? NSTextView
        if (event.isBareKey(49) && editor?.isEditable != true)
            || (event.isBareKey(53) && editor?.hasMarkedText() != true) {
            dismissPreview(with: event)
        } else {
            super.sendEvent(event)
        }
    }

    private func dismissPreview(with event: NSEvent) {
        if !event.isARepeat { (contentViewController as? ConversationSheetController)?.closeSheet() }
    }
}
