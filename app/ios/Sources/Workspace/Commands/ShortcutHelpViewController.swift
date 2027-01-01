import UIKit
import Combine

final class ShortcutHelpViewController: UICollectionViewController {
    private struct Row: Hashable {
        let title: String
        let keys: String
    }
    private let close: () -> Void
    private var source: UICollectionViewDiffableDataSource<String, Row>!
    private var observation: AnyCancellable?

    init(title: String = WorkspaceCommand.shortcutHelp.title, close: @escaping () -> Void) {
        self.close = close
        var layout = UICollectionLayoutListConfiguration(appearance: .insetGrouped)
        layout.headerMode = .supplementary
        super.init(collectionViewLayout: UICollectionViewCompositionalLayout.list(using: layout))
        self.title = title
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        addSettingsDoneButton(close)
        collectionView.allowsSelection = false
        let cell = UICollectionView.CellRegistration<UICollectionViewListCell, Row> { cell, _, row in
            var content = UIListContentConfiguration.valueCell()
            content.text = row.title
            content.secondaryText = row.keys
            cell.contentConfiguration = content
        }
        source = UICollectionViewDiffableDataSource(collectionView: collectionView) { list, path, row in
            list.dequeueConfiguredReusableCell(using: cell, for: path, item: row)
        }
        let header = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(
            elementKind: UICollectionView.elementKindSectionHeader
        ) { [weak self] cell, _, path in
            var content = cell.defaultContentConfiguration()
            content.text = self?.source.sectionIdentifier(for: path.section)
            cell.contentConfiguration = content
        }
        source.supplementaryViewProvider = { list, _, path in list.dequeueConfiguredReusableSupplementary(using: header, for: path) }
        refreshRows()
        observation = NotificationCenter.default.publisher(for: UserDefaults.didChangeNotification)
            .receive(on: DispatchQueue.main)
            .map { _ in ConversationPreferences.commandReturnSends }
            .prepend(ConversationPreferences.commandReturnSends)
            .removeDuplicates()
            .dropFirst()
            .sink { [weak self] _ in self?.refreshRows() }
    }

    private func refreshRows() {
        var snapshot = NSDiffableDataSourceSnapshot<String, Row>()
        for group in WorkspaceCommand.menuOrder {
            let rows = WorkspaceCommand.interfaceCommands.compactMap { command -> Row? in
                // Keep ⌘Return with the other Return variants in the composer section.
                guard command.menu == group, command != .steer, command != .submit, let keys = command.helpShortcutTitle else { return nil }
                return Row(title: command.tabPosition == nil ? command.title : L10n.text("转到组内第 1…8 个／最后一个标签页"), keys: keys)
            }
            if !rows.isEmpty {
                snapshot.appendSections([L10n.text(group.rawValue)])
                snapshot.appendItems(rows)
            }
        }
        snapshot.appendSections([L10n.text("输入区")])
        let commandReturn = ConversationPreferences.commandReturnSends
        snapshot.appendItems([Row(title: L10n.text("发送；运行中加入队列"), keys: commandReturn ? "⌘↩" : "↩"),
                              Row(title: L10n.text("换行"), keys: commandReturn ? "↩" : "⇧↩")])
        if let keys = WorkspaceCommand.steer.shortcutTitle {
            snapshot.appendItems([Row(title: L10n.text("插入正在运行的本轮"), keys: keys)])
        }
        snapshot.appendSections([L10n.text("会话列表")])
        snapshot.appendItems([Row(title: L10n.text("打开选中的会话"), keys: "↑ ↓"), Row(title: L10n.text("重命名"), keys: "↩"),
                              Row(title: L10n.text("删除"), keys: "⌘⌫")])
        snapshot.appendSections([WorkspaceCommand.focusTranscript.title])
        snapshot.appendItems([Row(title: L10n.text("在转录中逐行导航"), keys: "↑ ↓"),
                              Row(title: L10n.text("跳转到用户消息"), keys: "⌥↑ ⌥↓")])
        source.apply(snapshot, animatingDifferences: false)
    }

    override var keyCommands: [UIKeyCommand]? {
        [UIKeyCommand(title: L10n.text("关闭快捷键速查"), action: #selector(done), input: UIKeyCommand.inputEscape, modifierFlags: [])]
    }
    @objc private func done() { close() }
}
