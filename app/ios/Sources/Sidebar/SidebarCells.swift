import UIKit

/// Flat diffable snapshots do not preserve UIKit's outline indentation.
/// Reserve space beside the status mark and draw the same stems as the fork tree.
final class SidebarRowCell: WorkspacePointerCell {
    private static let step: CGFloat = 16
    private let stems = CAShapeLayer()
    private weak var column: UIView?
    private var fork: ForkNode?

    func leadingMark(_ mark: UIView, fork: ForkNode?) -> UICellAccessory {
        self.fork = fork
        let indent = CGFloat(fork?.depth ?? 0) * Self.step
        let width = 18 + indent
        let column = UIView(frame: CGRect(x: 0, y: 0, width: width, height: 22))
        column.isUserInteractionEnabled = false
        mark.frame = CGRect(x: 0, y: 0, width: 18, height: 22)
        column.addSubview(mark)
        self.column = column
        setNeedsLayout()
        return .customView(configuration: .init(customView: column, placement: .leading(), reservedLayoutWidth: .custom(width)))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard let fork, fork.depth > 0, let column, column.isDescendant(of: self) else {
            stems.removeFromSuperlayer()
            return
        }
        if stems.superlayer == nil { layer.addSublayer(stems) }
        stems.frame = CGRect(x: column.convert(column.bounds, to: self).minX + 26, y: 0,
                             width: CGFloat(fork.depth) * Self.step, height: bounds.height)
        stems.fillColor = nil
        stems.strokeColor = UIColor.separator.cgColor
        stems.path = ForkConnectors.path(fork, height: bounds.height, step: Self.step)
    }
}

@MainActor
enum SidebarCells {
    static func row(_ cell: SidebarRowCell, id: SidebarRowID, display: SidebarSnapshot.RowDisplay, toggleFork: @escaping () -> Void, retryManagement: (() -> Void)? = nil) {
        var content = cell.defaultContentConfiguration()
        content.text = display.title
        content.textProperties.numberOfLines = 1
        content.textProperties.lineBreakMode = .byTruncatingTail
        content.textProperties.font = .preferredFont(forTextStyle: display.unread ? .headline : .body)
        if display.isSideChat {
            content.image = SideChatIcon.image
            content.imageProperties.tintColor = .secondaryLabel
            content.imageToTextPadding = 5
        }
        var detail = [display.subtitle].compactMap { $0 }
        if let failure = display.managementFailure { detail.append(failure) }
        content.secondaryText = detail.isEmpty ? nil : detail.joined(separator: L10n.text("，"))
        content.secondaryTextProperties.numberOfLines = 0
        content.secondaryTextProperties.font = .preferredFont(forTextStyle: .caption1)
        content.secondaryTextProperties.color = display.managementFailure == nil ? .secondaryLabel : .systemRed
        cell.contentConfiguration = content
        let mark = Self.rowMarks(display, group: id.group)
        let leading = cell.leadingMark(mark, fork: display.fork)
        cell.accessories = display.isSideChat ? [leading] : [.multiselect(), leading]
        cell.accessibilityCustomActions = nil
        if let fork = display.fork, fork.hasChildren {
            let label = fork.expanded ? L10n.text("折叠分叉") : L10n.text("展开 {value} 个分叉", fork.hiddenDescendants)
            let button = UIButton(type: .system)
            var config = UIButton.Configuration.plain()
            config.image = UIImage(systemName: fork.expanded ? "chevron.down" : "chevron.right")
            config.preferredSymbolConfigurationForImage = .init(pointSize: 11, weight: .semibold)
            config.baseForegroundColor = .secondaryLabel
            if !fork.expanded { config.title = String(fork.hiddenDescendants) }
            config.imagePadding = 4
            button.configuration = config
            button.isPointerInteractionEnabled = true
            button.isEnabled = !fork.autoExpanded
            button.accessibilityLabel = fork.autoExpanded ? L10n.text("分叉已自动展开") : label
            button.toolTip = button.accessibilityLabel
            cell.accessories.append(.customView(configuration: .init(customView: button, placement: .trailing())))
            if fork.autoExpanded {
                detail.append(L10n.text("分叉已自动展开"))
            } else {
                button.addAction(UIAction { _ in toggleFork() }, for: .touchUpInside)
                cell.accessibilityCustomActions = [UIAccessibilityCustomAction(name: label) { _ in
                    toggleFork()
                    return true
                }]
            }
        }
        if display.managementFailure != nil, let retryManagement {
            let button = UIButton(type: .system)
            var configuration = UIButton.Configuration.plain()
            configuration.title = L10n.text("重试")
            configuration.contentInsets = NSDirectionalEdgeInsets(top: 2, leading: 8, bottom: 2, trailing: 8)
            button.configuration = configuration
            button.titleLabel?.font = .preferredFont(forTextStyle: .caption1)
            button.addAction(UIAction { _ in retryManagement() }, for: .touchUpInside)
            button.accessibilityLabel = L10n.text("重试整理会话")
            cell.accessories.append(.customView(configuration: .init(customView: button, placement: .trailing())))
            detail.append(L10n.text("整理失败"))
        }
        if display.isSideChat { detail.append(L10n.text("临时侧聊")) }
        if let device = display.device { detail.insert(device, at: 0) }
        if let label = display.activity.indicator.label { detail.append(label) }
        if display.unread { detail.append(display.failed ? L10n.text("未读，上一轮失败") : L10n.text("未读")) }
        if display.pinned { detail.append(L10n.text("已置顶")) }
        cell.accessibilityLabel = display.title
        cell.accessibilityValue = detail.joined(separator: L10n.text("，"))
    }

    static func rowMarks(_ display: SidebarSnapshot.RowDisplay, group: ConversationGroupKey) -> UIView {
        let activity: UIView?
        if display.managing || display.activity.indicator == .running {
            activity = Self.spinner()
        } else if display.activity.indicator == .waiting {
            activity = Self.symbol("hand.raised.fill", tint: .systemOrange)
        } else if display.activity.indicator != .none {
            activity = Self.symbol("terminal", tint: .secondaryLabel)
        } else {
            activity = nil
        }
        let marks = UIView(frame: CGRect(x: 0, y: 0, width: 18, height: 22))
        if let activity {
            activity.accessibilityIdentifier = "conversation-list-activity"
            activity.frame = marks.bounds
            marks.addSubview(activity)
            if display.unread {
                // The adaptive opaque ring separates the dot from the symbol and row background.
                let badge = UIView(frame: CGRect(x: 10, y: 1, width: 8, height: 8))
                badge.accessibilityIdentifier = "conversation-list-unread"
                badge.backgroundColor = .systemBackground
                badge.layer.cornerRadius = 4
                let dot = UIView(frame: badge.bounds.insetBy(dx: 1, dy: 1))
                dot.backgroundColor = display.failed ? .systemRed : .tintColor
                dot.layer.cornerRadius = 3
                badge.addSubview(dot)
                marks.addSubview(badge)
            }
        } else if display.unread {
            let unread = display.failed ? Self.symbol("exclamationmark.circle.fill", tint: .systemRed)
                : Self.symbol("circle.fill", tint: .tintColor, size: 8)
            unread.accessibilityIdentifier = "conversation-list-unread"
            unread.frame = marks.bounds
            marks.addSubview(unread)
        } else if display.pinned, group != .pinned {
            let pin = Self.symbol("pin.fill", tint: .tertiaryLabel, size: 11)
            pin.frame = marks.bounds
            marks.addSubview(pin)
        }
        return marks
    }

    private static func leading(_ view: UIView) -> UICellAccessory {
        .customView(configuration: .init(customView: view, placement: .leading(), reservedLayoutWidth: .custom(18)))
    }

    private static func spinner() -> UIActivityIndicatorView {
        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.startAnimating()
        return spinner
    }

    static func notice(_ cell: UICollectionViewListCell, _ notice: SidebarNotice) {
        var content = cell.defaultContentConfiguration()
        content.text = notice.title
        content.textProperties.font = .preferredFont(forTextStyle: .footnote)
        content.textProperties.color = notice.action == nil ? .secondaryLabel : .tintColor
        content.textProperties.numberOfLines = 0
        content.secondaryText = notice.detail
        content.secondaryTextProperties.numberOfLines = 0
        content.secondaryTextProperties.font = .preferredFont(forTextStyle: .caption1)
        content.secondaryTextProperties.color = .secondaryLabel
        cell.contentConfiguration = content
        cell.accessories = notice.loading ? [Self.leading(Self.spinner())] : []
        cell.accessibilityLabel = notice.title
        cell.accessibilityValue = notice.detail
        cell.accessibilityTraits = notice.action == nil ? .staticText : .button
    }


    static func header(_ header: UICollectionViewListCell, _ display: SidebarSnapshot.HeaderDisplay) {
        var content = UIListContentConfiguration.header()
        content.text = display.title
        let detail = [display.device, display.summary.scope].compactMap { $0 }
        content.secondaryText = detail.isEmpty ? nil : detail.joined(separator: L10n.text("，"))
        content.secondaryTextProperties.numberOfLines = 0
        content.textProperties.numberOfLines = 1
        header.contentConfiguration = content
        var accessories: [UICellAccessory] = []
        if !display.searching {
            let chevron = Self.symbol(display.collapsed ? "chevron.right" : "chevron.down", tint: .tertiaryLabel, size: 11)
            accessories.append(Self.leading(chevron))
        }
        let signals = UIStackView()
        signals.spacing = 5
        signals.alignment = .center
        var spoken = detail + [L10n.text("{value} 个会话", display.count)]
        if !display.searching { spoken.append(display.collapsed ? L10n.text("已折叠") : L10n.text("已展开")) }
        for signal in display.summary.present {
            spoken.append(signal.description(display.summary.counts[signal, default: 0]))
            switch signal {
            case .running: signals.addArrangedSubview(Self.spinner())
            case .background: signals.addArrangedSubview(Self.symbol("terminal", tint: .secondaryLabel))
            case .waiting: signals.addArrangedSubview(Self.symbol("hand.raised.fill", tint: .systemOrange))
            case .failed: signals.addArrangedSubview(Self.symbol("exclamationmark.circle.fill", tint: .systemRed))
            case .unread: signals.addArrangedSubview(Self.symbol("circle.fill", tint: .tintColor, size: 7))
            }
        }
        let count = UILabel()
        count.text = "\(display.count)"
        count.font = .monospacedDigitSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .footnote).pointSize, weight: .regular)
        count.textAlignment = header.effectiveUserInterfaceLayoutDirection == .rightToLeft ? .left : .right
        count.setContentCompressionResistancePriority(.required, for: .horizontal)
        count.textColor = .secondaryLabel
        signals.addArrangedSubview(count)
        signals.frame.size = signals.systemLayoutSizeFitting(UIView.layoutFittingCompressedSize)
        accessories.append(.customView(configuration: .init(customView: signals, placement: .trailing())))
        header.accessories = accessories
        header.isAccessibilityElement = true
        header.accessibilityLabel = display.title
        header.accessibilityValue = spoken.joined(separator: L10n.text("，"))
        header.accessibilityTraits = display.searching ? .header : [.header, .button]
    }

    private static func symbol(_ name: String, tint: UIColor, size: CGFloat = 13) -> UIImageView {
        let image = UIImageView(image: UIImage(systemName: name, withConfiguration: UIImage.SymbolConfiguration(pointSize: size)))
        image.tintColor = tint
        image.contentMode = .center
        return image
    }
}

extension ConversationRunIndicator {
    var label: String? {
        switch self {
        case .none: nil
        case .waiting: L10n.text("等待你处理")
        case .running: L10n.text("正在运行")
        case .backgroundTasks: L10n.text("后台任务正在运行")
        case .subagents: L10n.text("子代理正在运行")
        case .background: L10n.text("后台仍在运行")
        }
    }
}
