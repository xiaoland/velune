import UIKit

@MainActor
final class ToolHeaderView: UIView {
    static let minimumHeight: CGFloat = 50
    private static let buttonSize: CGFloat = 44
    private static let titleFont = UIFont.systemFont(ofSize: 13, weight: .semibold)
    private let separator = UIView()
    private let subject = UIButton(type: .system)
    private var revealing: (() -> Void)?

    static func height(for traits: UITraitCollection) -> CGFloat {
        let title = UIFontMetrics(forTextStyle: .subheadline).scaledFont(for: titleFont, compatibleWith: traits)
        return max(minimumHeight, ceil(title.lineHeight) + 8)
    }

    init(kind: ToolWindowKind, controller: WorkspaceController, primary: UIButton?, menuButton: UIButton?,
         menuItems: @escaping () -> [UIMenuElement]) {
        super.init(frame: .zero)
        accessibilityIdentifier = "dock-header-\(kind.rawValue)"
        backgroundColor = .secondarySystemBackground
        let title = UILabel()
        title.text = kind.title
        title.font = UIFontMetrics(forTextStyle: .subheadline).scaledFont(for: Self.titleFont, compatibleWith: traitCollection)
        title.adjustsFontForContentSizeCategory = true
        title.textColor = .secondaryLabel
        title.accessibilityTraits = .header
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        let places = menuButton ?? Self.button("ellipsis", label: kind == .backgroundTasks ? L10n.text("后台任务操作与位置")
                                               : L10n.text("{value}的位置", kind.title))
        places.showsMenuAsPrimaryAction = true
        places.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak controller] complete in
            guard let controller else { return complete([]) }
            let positions = controller.positionMenu(for: kind)
            let actions = menuItems()
            complete(actions.isEmpty ? positions.children : [UIMenu(options: .displayInline, children: actions), positions])
        }])

        let close = Self.button("xmark", label: kind == .composer ? L10n.text("放回各个面板") : L10n.text("隐藏{value}", kind.title))
        close.addAction(UIAction { [weak controller] _ in
            if kind == .composer { controller?.moveTool(kind, to: .builtIn) }
            else { controller?.windowStore.mutate { $0.tools.toggle(kind) } }
        }, for: .touchUpInside)

        var subjectConfiguration = UIButton.Configuration.plain()
        subjectConfiguration.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 6, bottom: 0, trailing: 6)
        subjectConfiguration.titleLineBreakMode = .byTruncatingTail
        subject.configuration = subjectConfiguration
        subject.contentHorizontalAlignment = .leading
        subject.accessibilityIdentifier = "dock-subject-\(kind.rawValue)"
        subject.isHidden = true
        subject.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        subject.setContentHuggingPriority(.defaultLow, for: .horizontal)
        subject.addAction(UIAction { [weak self] _ in self?.revealing?() }, for: .touchUpInside)
        // The subject fills spare space when visible, otherwise the title
        // does. Neither should stretch a button to fill a wide dock.
        title.setContentHuggingPriority(.defaultLow + 1, for: .horizontal)

        let actions: [UIView] = primary.map { [$0] } ?? []
        let row = UIStackView(arrangedSubviews: [title, subject] + actions + [places, close])
        row.alignment = .center
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        separator.backgroundColor = .separator
        addSubview(separator)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            row.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    required init(coder: NSCoder) { fatalError() }

    /// Names the conversation this tool follows; tapping brings its group to the front. nil hides the label.
    func setSubject(_ text: String?, reveal: (() -> Void)?) {
        revealing = reveal
        subject.isHidden = text == nil
        subject.configuration?.attributedTitle = text.map {
            AttributedString($0, attributes: AttributeContainer([.font: UIFont.preferredFont(forTextStyle: .subheadline),
                                                                  .foregroundColor: UIColor.secondaryLabel]))
        }
        subject.accessibilityLabel = text
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let pixel = 1 / max(1, traitCollection.displayScale)
        separator.frame = CGRect(x: 0, y: bounds.height - pixel, width: bounds.width, height: pixel)
    }

    static func button(_ symbol: String, label: String) -> UIButton {
        let button = UIButton(type: .system)
        button.setImage(UIImage(systemName: symbol), for: .normal)
        button.setPreferredSymbolConfiguration(.init(pointSize: 14, weight: .medium), forImageIn: .normal)
        button.tintColor = .secondaryLabel
        button.useWorkspaceIconHover()
        button.accessibilityLabel = label
        let width = button.widthAnchor.constraint(equalToConstant: buttonSize)
        width.priority = .defaultHigh
        width.isActive = true
        button.heightAnchor.constraint(equalToConstant: buttonSize).isActive = true
        return button
    }
}
