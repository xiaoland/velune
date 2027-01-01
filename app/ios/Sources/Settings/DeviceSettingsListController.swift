import UIKit
import Combine

final class DeviceSettingsCell: UICollectionViewListCell {
    struct Controls: Equatable {
        let id: String
        // The same row ID can name a different device. Refresh the label that VoiceOver reads.
        let title: String
        let enabled: Bool
        let disclosure: Bool
        let checked: Bool
        let toggle: Bool?
        let menu: Bool
        let reorderable: Bool
        let choice: Bool
        let busy: Bool
    }
    var controls: Controls?
    private weak var editor: UITextField?

    func showEditor(_ field: UITextField?) {
        if field === editor, field == nil || field?.superview === contentView { return }
        if editor?.superview === contentView { editor?.removeFromSuperview() }
        editor = field
        guard let field else { return }
        field.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(field)
        let margins = contentView.layoutMarginsGuide
        NSLayoutConstraint.activate([
            field.leadingAnchor.constraint(equalTo: margins.leadingAnchor),
            field.trailingAnchor.constraint(equalTo: margins.trailingAnchor),
            field.centerYAnchor.constraint(equalTo: contentView.centerYAnchor)
        ])
    }
}

/// Stable row identities let service updates change status without disturbing
/// an open menu, a focused field, or the user's position in the list.
class DeviceSettingsListController: UIViewController, UICollectionViewDelegate {
    struct Row: Equatable {
        let id: String
        let title: String
        var detail: String?
        var symbol: String?
        var enabled = true
        var disclosure = false
        var checked = false
        var toggle: Bool?
        var menu = false
        var reorderable = false
        var choice = false
        var busy = false
        /// A command in the list, drawn in the tint like a text button.
        var action = false
        /// An action command that removes or revokes something, drawn in red.
        var destructive = false
    }
    var subscriptions = Set<AnyCancellable>()
    private(set) var list: UICollectionView!
    private(set) var source: UICollectionViewDiffableDataSource<String, String>!
    private var displays: [String: Row] = [:]
    private var scheduled = false
    var listAppearance: UICollectionLayoutListConfiguration.Appearance { .insetGrouped }
    var keepsSelection: Bool { false }

    override func viewDidLoad() {
        super.viewDidLoad()
        var config = UICollectionLayoutListConfiguration(appearance: listAppearance)
        config.headerMode = listAppearance == .sidebar ? .none : .supplementary
        config.trailingSwipeActionsConfigurationProvider = { [weak self] path in
            guard let self, let id = self.source.itemIdentifier(for: path) else { return nil }
            return self.swipe(id)
        }
        list = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        list.delegate = self
        list.allowsFocus = true
        list.keyboardDismissMode = .interactive
        view.backgroundColor = listAppearance == .sidebar ? .secondarySystemBackground : .systemGroupedBackground
        list.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(list)
        let safe = view.safeAreaLayoutGuide
        let fullWidth = list.widthAnchor.constraint(equalTo: safe.widthAnchor)
        fullWidth.priority = .defaultHigh
        NSLayoutConstraint.activate([
            fullWidth, list.widthAnchor.constraint(lessThanOrEqualToConstant: 780),
            list.centerXAnchor.constraint(equalTo: safe.centerXAnchor),
            list.topAnchor.constraint(equalTo: safe.topAnchor),
            list.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor)
        ])
        let cells = UICollectionView.CellRegistration<DeviceSettingsCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.displays[id] else { return }
            var content = cell.defaultContentConfiguration()
            content.text = row.title
            content.secondaryText = row.detail
            content.secondaryTextProperties.numberOfLines = 0
            content.image = row.symbol.flatMap(UIImage.init(systemName:))
            if !row.enabled { content.textProperties.color = .secondaryLabel }
            else if row.destructive { content.textProperties.color = .systemRed }
            else if row.action { content.textProperties.color = cell.tintColor }
            cell.contentConfiguration = content
            cell.showEditor(self.field(for: id))
            let controls = DeviceSettingsCell.Controls(id: id, title: row.title, enabled: row.enabled, disclosure: row.disclosure, checked: row.checked,
                                                       toggle: row.toggle, menu: row.menu, reorderable: row.reorderable,
                                                       choice: row.choice, busy: row.busy)
            guard cell.controls != controls else { return }
            cell.controls = controls
            var accessories: [UICellAccessory] = []
            if row.busy {
                let spinner = UIActivityIndicatorView(style: .medium)
                spinner.startAnimating()
                spinner.accessibilityLabel = L10n.text("正在处理")
                accessories.append(.customView(configuration: .init(customView: spinner, placement: .trailing())))
            }
            if row.checked { accessories.append(.checkmark()) }
            if row.disclosure { accessories.append(.disclosureIndicator()) }
            if let value = row.toggle {
                let control = UISwitch()
                control.isOn = value
                control.accessibilityLabel = controls.title
                control.isEnabled = row.enabled
                control.addAction(UIAction { [weak self, weak control] _ in
                    guard let control else { return }
                    let requested = control.isOn
                    control.setOn(value, animated: false)
                    self?.toggle(id, requested)
                }, for: .valueChanged)
                accessories.append(.customView(configuration: .init(customView: control, placement: .trailing())))
            }
            if row.menu || row.choice {
                let button = UIButton(type: .system)
                button.setImage(UIImage(systemName: row.choice ? "chevron.up.chevron.down" : "ellipsis.circle"), for: .normal)
                button.accessibilityLabel = row.choice ? controls.title : L10n.text("{value}，更多操作", controls.title)
                button.isEnabled = row.enabled
                button.isPointerInteractionEnabled = true
                button.showsMenuAsPrimaryAction = true
                button.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak self] complete in
                    complete(self?.actions(id) ?? [])
                }])
                accessories.append(.customView(configuration: .init(customView: button, placement: .trailing())))
            }
            if row.reorderable { accessories.append(.reorder(displayed: .always)) }
            self.configureField(id, cell: cell, accessories: &accessories)
            cell.accessories = accessories
        }
        source = UICollectionViewDiffableDataSource(collectionView: list) { list, path, id in
            list.dequeueConfiguredReusableCell(using: cells, for: path, item: id)
        }
        let headers = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(elementKind: UICollectionView.elementKindSectionHeader) { [weak self] header, _, path in
            var content = header.defaultContentConfiguration()
            content.text = self?.source.sectionIdentifier(for: path.section)
            header.contentConfiguration = content
        }
        source.supplementaryViewProvider = { list, _, path in list.dequeueConfiguredReusableSupplementary(using: headers, for: path) }
    }

    func sections() -> [(String, [Row])] { [] }
    func select(_ id: String) {}
    func toggle(_ id: String, _ on: Bool) {}
    func actions(_ id: String) -> [UIMenuElement] { [] }
    func swipe(_ id: String) -> UISwipeActionsConfiguration? { nil }
    func field(for id: String) -> UITextField? { nil }
    func configureField(_ id: String, cell: UICollectionViewListCell, accessories: inout [UICellAccessory]) {}

    func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.refreshRows()
        }
    }

    func refreshRows() {
        var next = NSDiffableDataSourceSnapshot<String, String>()
        var rows = [String: Row]()
        for (section, items) in sections() where !items.isEmpty {
            next.appendSections([section])
            next.appendItems(items.map(\.id), toSection: section)
            for row in items { rows[row.id] = row }
        }
        let previous = source.snapshot()
        let changed = rows.keys.filter { displays[$0] != nil && rows[$0] != displays[$0] }
        guard !changed.isEmpty || previous.sectionIdentifiers != next.sectionIdentifiers || previous.itemIdentifiers != next.itemIdentifiers else { return }
        displays = rows
        next.reconfigureItems(Array(changed))
        source.apply(next, animatingDifferences: false)
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        guard let id = source.itemIdentifier(for: indexPath), let row = displays[id] else { return false }
        return row.enabled && !row.choice
    }

    func collectionView(_ collectionView: UICollectionView, performPrimaryActionForItemAt indexPath: IndexPath) {
        guard let id = source.itemIdentifier(for: indexPath), let row = displays[id], row.enabled, !row.choice else { return }
        if !keepsSelection { collectionView.deselectItem(at: indexPath, animated: true) }
        if let on = row.toggle { toggle(id, !on) }
        else { select(id) }
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard let path = indexPaths.first, let id = source.itemIdentifier(for: path),
              let row = displays[id], row.enabled, row.menu || row.choice else { return nil }
        return UIContextMenuConfiguration(identifier: id as NSString, previewProvider: {
            let preview = UIViewController()
            let label = UILabel()
            label.font = .preferredFont(forTextStyle: .body)
            label.numberOfLines = 0
            label.text = [row.title, row.detail].compactMap { $0 }.joined(separator: "\n")
            label.translatesAutoresizingMaskIntoConstraints = false
            preview.view.backgroundColor = .secondarySystemGroupedBackground
            preview.view.addSubview(label)
            let margins = preview.view.layoutMarginsGuide
            NSLayoutConstraint.activate([label.leadingAnchor.constraint(equalTo: margins.leadingAnchor),
                                         label.trailingAnchor.constraint(equalTo: margins.trailingAnchor),
                                         label.centerYAnchor.constraint(equalTo: margins.centerYAnchor)])
            preview.preferredContentSize = CGSize(width: 320, height: label.sizeThatFits(CGSize(width: 280, height: CGFloat.greatestFiniteMagnitude)).height + 40)
            return preview
        }) { [weak self] _ in
            UIMenu(children: self?.actions(id) ?? [])
        }
    }

    func confirm(_ title: String, message: String, action: String, perform: @escaping () -> Void) {
        let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: action, style: .destructive) { _ in perform() })
        present(alert, animated: true)
    }
}

#if DEBUG
extension DeviceSettingsListController {
    var acceptanceRows: [[String: Any]] {
        guard let snapshot = source?.snapshot() else { return [] }
        return snapshot.itemIdentifiers.compactMap { id in
            guard let row = displays[id] else { return nil }
            var report: [String: Any] = ["id": id, "title": row.title, "detail": row.detail ?? "", "enabled": row.enabled]
            report["toggle"] = row.toggle
            return report
        }
    }
}
#endif
