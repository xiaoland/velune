import AppKit
import Combine

@MainActor final class ToolHeaderView: PaneHeaderView {
    private static let actionSize: CGFloat = 20
    private weak var model: ConversationWindowModel?
    private var appearanceWatch: AnyCancellable?
    private let row = NSStackView()
    private var suppliedActions: [WorkspaceActionButton] = []
    private var actionConstraints: [NSLayoutConstraint] = []
    private let subject = NSButton()
    private let summary = NSTextField(labelWithString: "")
    private var revealing: (() -> Void)?
    /// The conversation named by the secondary label; nil while the header shows no subject.
    private(set) var subjectText: String?
    private(set) var subjectTabID: UUID?
    let kind: ToolWindowKind

    init(window: ConversationWindowModel, kind: ToolWindowKind) {
        model = window
        self.kind = kind
        super.init(frame: .zero)
        let title = NSTextField(labelWithString: kind.title)
        title.identifier = .init("tool-title-\(kind.rawValue)")
        title.textColor = .secondaryLabelColor
        title.lineBreakMode = .byTruncatingTail
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        subject.identifier = .init("tool-subject-\(kind.rawValue)")
        subject.isBordered = false
        subject.alignment = .left
        subject.lineBreakMode = .byTruncatingTail
        subject.target = self
        subject.action = #selector(revealSubject)
        subject.isHidden = true
        // The subject yields first: it truncates before the title or the actions lose room, and takes the spare width.
        subject.setContentCompressionResistancePriority(.init(200), for: .horizontal)
        subject.setContentHuggingPriority(.init(200), for: .horizontal)
        let places = WorkspaceActionButton(symbol: "ellipsis", label: L10n.text("{value}的位置", kind.title))
        places.identifier = .init("tool-place-\(kind.rawValue)")
        places.toolTip = L10n.text("移到其他位置")
        places.perform = { [weak self, weak places] in
            guard let self, let places else { return }
            self.makeMenu()?.popUp(positioning: nil, at: NSPoint(x: 0, y: places.bounds.maxY), in: places)
        }
        let close = WorkspaceActionButton(symbol: "xmark", label: L10n.text("隐藏{value}", kind.title))
        close.identifier = .init("tool-hide-\(kind.rawValue)")
        if kind == .composer { close.toolTip = L10n.text("放回各个面板") }
        close.perform = { [weak window] in window?.tools.hide(kind) }
        row.addArrangedSubview(title)
        row.addArrangedSubview(subject)
        summary.textColor = .secondaryLabelColor
        summary.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        summary.isHidden = true
        row.addArrangedSubview(summary)
        row.addArrangedSubview(places)
        row.addArrangedSubview(close)
        row.distribution = .fill
        row.spacing = 4
        row.alignment = .centerY
        row.translatesAutoresizingMaskIntoConstraints = false
        body.addSubview(row)
        NSLayoutConstraint.activate([
            places.widthAnchor.constraint(equalToConstant: Self.actionSize),
            places.heightAnchor.constraint(equalToConstant: Self.actionSize),
            close.widthAnchor.constraint(equalToConstant: Self.actionSize),
            close.heightAnchor.constraint(equalToConstant: Self.actionSize),
            row.leadingAnchor.constraint(equalTo: body.leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: body.trailingAnchor, constant: -8),
            row.centerYAnchor.constraint(equalTo: body.centerYAnchor),
        ])
        appearanceWatch = AppearancePreferences.shared.$values.sink { values in
            title.font = values.uiFont(size: 12, weight: .semibold)
        }
    }

    /// Names the conversation the tool below follows; click brings that conversation's group to the front.
    func setSubject(_ target: ToolTarget?, reveal: @escaping (ToolTarget) -> Void) {
        subjectText = target?.subject
        subjectTabID = target?.tab.id
        subject.isHidden = target == nil
        subject.attributedTitle = NSAttributedString(string: target?.subject ?? "", attributes: [
            .font: AppearancePreferences.shared.values.uiFont(size: 12), .foregroundColor: NSColor.secondaryLabelColor,
        ])
        subject.toolTip = target.map { L10n.text("定位到{value}", $0.subject) }
        subject.setAccessibilityLabel(target.map { L10n.text("{value}正在跟随的会话", kind.title) + "：" + $0.subject })
        revealing = target.map { target in { reveal(target) } }
    }

    /// Totals the tool below reports, at the trailing side of its title bar.
    func setSummary(_ text: String) {
        summary.stringValue = text
        summary.isHidden = text.isEmpty
    }

    @objc private func revealSubject() { revealing?() }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func setActions(_ buttons: [WorkspaceActionButton]) {
        NSLayoutConstraint.deactivate(actionConstraints)
        for button in suppliedActions {
            row.removeArrangedSubview(button)
            button.removeFromSuperview()
        }
        suppliedActions = buttons
        let first = (row.arrangedSubviews.firstIndex(of: summary) ?? 0) + 1
        for (index, button) in buttons.enumerated() { row.insertArrangedSubview(button, at: first + index) }
        actionConstraints = buttons.flatMap { button in
            [button.widthAnchor.constraint(equalToConstant: Self.actionSize),
             button.heightAnchor.constraint(equalToConstant: Self.actionSize)]
        }
        NSLayoutConstraint.activate(actionConstraints)
    }

    override func menu(for event: NSEvent) -> NSMenu? { makeMenu() }

    private var pressed: NSEvent?
    override func mouseDown(with event: NSEvent) { pressed = event }
    override func mouseUp(with event: NSEvent) { pressed = nil }
    override func mouseDragged(with event: NSEvent) {
        guard let start = pressed, ToolDrag.beginIfMoved(kind: kind, model: model, view: self, pressed: start, current: event) else { return }
        pressed = nil
    }

    private func makeMenu() -> NSMenu? { model?.placeMenuItem(for: kind).submenu }
}
