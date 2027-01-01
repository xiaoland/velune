import AppKit

@MainActor final class SessionListAuxiliaryCell: NSTableCellView {
    static let reuseID = NSUserInterfaceItemIdentifier("session-list-auxiliary")
    private let title = NSTextField(labelWithString: "")
    private let detail = NSTextField(wrappingLabelWithString: "")
    private let spinner = NSProgressIndicator()
    private let button = NSButton(title: "", target: nil, action: nil)
    private var perform: (() -> Void)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        identifier = Self.reuseID
        title.textColor = .secondaryLabelColor
        title.lineBreakMode = .byTruncatingTail
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        detail.textColor = .secondaryLabelColor
        detail.maximumNumberOfLines = 2
        detail.isSelectable = true
        detail.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.widthAnchor.constraint(equalToConstant: 14).isActive = true
        spinner.heightAnchor.constraint(equalToConstant: 14).isActive = true
        button.bezelStyle = .inline
        button.target = self
        button.action = #selector(invoke)
        let line = NSStackView(views: [title, spinner, button])
        line.spacing = 5
        line.alignment = .centerY
        let stack = NSStackView(views: [line, detail])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 2
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -9),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func configure(title: String = "", detail: String? = nil, button: String? = nil, buttonLabel: String? = nil,
                   loading: Bool = false, enabled: Bool = true, perform: (() -> Void)? = nil) {
        let font = AppearancePreferences.shared.values.uiFont(size: 11)
        self.title.font = font
        self.detail.font = font
        self.button.font = font
        self.title.stringValue = title
        self.title.isHidden = title.isEmpty
        self.detail.stringValue = detail ?? ""
        self.detail.isHidden = detail == nil
        self.detail.toolTip = detail
        self.button.title = button ?? ""
        self.button.isHidden = button == nil
        self.button.isEnabled = enabled
        self.button.setAccessibilityTitle(buttonLabel ?? button)
        self.button.toolTip = buttonLabel
        self.perform = perform
        spinner.isHidden = !loading
        if loading { spinner.startAnimation(nil) } else { spinner.stopAnimation(nil) }
    }

    func page(loaded: UInt32, total: UInt32, loading: Bool, error: String?, source: String?, load: @escaping () -> Void) {
        let title: String
        if let source {
            title = total > loaded ? L10n.text("显示「{0}」其余 {1} 个会话", source, total - loaded) : L10n.text("加载「{value}」更多会话", source)
        } else {
            title = total > loaded ? L10n.text("显示其余 {value} 个会话", total - loaded) : L10n.text("加载更多会话")
        }
        let progress = L10n.text("（{0} / {1}）", loaded, total)
        if loading {
            configure(title: L10n.text("正在加载…{value}", progress), loading: true)
        } else if let error {
            configure(detail: error, button: L10n.text("重试"), buttonLabel: L10n.text("重试加载更多会话{value}", progress), perform: load)
        } else {
            configure(button: title, buttonLabel: "\(title)\(progress)", perform: load)
        }
    }

    @objc private func invoke() { perform?() }
}
