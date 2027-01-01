import AppKit

@MainActor final class ReadFailureView: NSStackView {
    private let retryButton: ConversationActionButton?
    private var explanation: NSTextField?
    private var unabridged: NSTextField?
    private var details: NSButton?
    private let detailsPopover = NSPopover()

    var retryEnabled: Bool {
        get { retryButton?.isEnabled == true }
        set { retryButton?.isEnabled = newValue }
    }

    init(title: String, detail: String?, icon: String = "exclamationmark.circle",
         retryDisabled: Bool = false, retryLabel: String = L10n.text("重试"), retry: (() -> Void)? = nil) {
        retryButton = retry.map { ConversationActionButton(retryLabel, perform: $0) }
        super.init(frame: .zero)
        orientation = .horizontal
        alignment = .top
        spacing = 8
        edgeInsets = NSEdgeInsets(top: 10, left: 12, bottom: 10, right: 12)
        let symbol = NSImageView()
        symbol.image = NSImage(systemSymbolName: icon, accessibilityDescription: nil)
        symbol.contentTintColor = .secondaryLabelColor
        symbol.setAccessibilityElement(false)
        symbol.setContentCompressionResistancePriority(.required, for: .horizontal)
        symbol.setContentHuggingPriority(.required, for: .horizontal)

        let label = NSTextField(wrappingLabelWithString: title)
        label.font = AppearancePreferences.shared.values.uiFont(size: 12, weight: .semibold)
        let text = NSStackView(views: [label])
        text.orientation = .vertical
        text.alignment = .leading
        text.spacing = 3
        if let detail {
            let explanation = NSTextField(wrappingLabelWithString: detail)
            explanation.isSelectable = true
            explanation.maximumNumberOfLines = 3
            explanation.font = AppearancePreferences.shared.values.uiFont(size: 11)
            explanation.textColor = .secondaryLabelColor
            explanation.toolTip = detail
            explanation.cell?.truncatesLastVisibleLine = true
            text.addArrangedSubview(explanation)
            self.explanation = explanation
            let unabridged = NSTextField(wrappingLabelWithString: detail)
            unabridged.font = explanation.font
            self.unabridged = unabridged
            let details = NSButton(title: L10n.text("错误详情…"), target: self, action: #selector(showDetails(_:)))
            details.bezelStyle = .inline
            details.controlSize = .small
            details.setContentHuggingPriority(.required, for: .horizontal)
            details.isHidden = true
            text.addArrangedSubview(details)
            self.details = details
        }
        addArrangedSubview(symbol)
        addArrangedSubview(text)
        text.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -edgeInsets.bottom).isActive = true
        if let button = retryButton {
            button.controlSize = .small
            button.isEnabled = !retryDisabled
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
            addArrangedSubview(button)
        }
    }

    override func layout() {
        super.layout()
        guard let explanation, let details, let unabridged, explanation.bounds.width > 0 else { return }
        unabridged.preferredMaxLayoutWidth = explanation.bounds.width
        let fits = ceil(unabridged.intrinsicContentSize.height) <= ceil(explanation.bounds.height)
        if details.isHidden != fits { details.isHidden = fits }
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { detailsPopover.close() }
    }

    @objc private func showDetails(_ sender: NSButton) {
        guard window?.isVisible == true, let explanation else { return }
        detailsPopover.showFailure(explanation.stringValue, from: sender)
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}

@MainActor final class ConversationActionButton: NSButton {
    private let perform: () -> Void

    init(_ title: String, perform: @escaping () -> Void) {
        self.perform = perform
        super.init(frame: .zero)
        self.title = title
        bezelStyle = .rounded
        target = self
        action = #selector(invoke)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func invoke() { if isEnabled { perform() } }
}


@MainActor extension NSPopover {
    func showFailure(_ message: String, from sender: NSButton) {
        let scroll = NSTextView.scrollableTextView()
        scroll.hasVerticalScroller = true
        if let text = scroll.documentView as? NSTextView {
            text.string = message
            text.isEditable = false
            text.font = AppearancePreferences.shared.values.uiFont(size: 13)
            text.textContainerInset = NSSize(width: 14, height: 14)
        }
        let controller = NSViewController()
        scroll.frame.size = NSSize(width: 560, height: 280)
        controller.view = scroll
        self.contentViewController = controller
        self.contentSize = scroll.frame.size
        self.behavior = .transient
        self.show(relativeTo: sender.bounds, of: sender, preferredEdge: .maxY)
    }
}
