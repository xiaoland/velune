import UIKit
import Combine

@MainActor
final class PaletteViewController: UIViewController, UICollectionViewDelegate, UITextFieldDelegate {
    let mode: PaletteMode
    private let workspace: WorkspaceController
    private let close: ((() -> Void)?) -> Void
    private let field = UITextField()
    private let remoteStatus = UILabel()
    private lazy var remoteClient = RemoteClient()
    private var remoteBrowsers: [ConversationBrowserModel] = []
    private var remoteObservations = Set<AnyCancellable>()
    private var requests: [Task<Void, Never>] = []
    private var archiveFailures = Set<String>()
    private var searchesConversations: Bool { mode == .conversations || mode == .commands || mode == .archived }
    private var query: String { (field.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines) }
    private let list = UICollectionView(frame: .zero, collectionViewLayout:
        UICollectionViewCompositionalLayout.list(using: .init(appearance: .plain)))
    private var source: UICollectionViewDiffableDataSource<Int, String>!
    private var items: [String: PaletteItem] = [:]
    private struct Display: Equatable {
        let title: String
        let detail: String?
        let shortcut: String?
        let checked: Bool
        let enabled: Bool
        init(_ item: PaletteItem) {
            title = item.title
            detail = item.detail
            shortcut = item.shortcut
            checked = item.checked
            enabled = item.enabled
        }
    }
    private var displays: [String: Display] = [:]
    private var observation: AnyCancellable?
    private var scheduled = false

    init(mode: PaletteMode, workspace: WorkspaceController, close: @escaping ((() -> Void)?) -> Void) {
        self.mode = mode
        self.workspace = workspace
        self.close = close
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        field.placeholder = workspace.palettePrompt
        field.borderStyle = .roundedRect
        field.clearButtonMode = .whileEditing
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.font = .preferredFont(forTextStyle: .title3)
        field.adjustsFontForContentSizeCategory = true
        field.returnKeyType = .go
        field.delegate = self
        field.addTarget(self, action: #selector(queryChanged), for: .editingChanged)
        list.delegate = self
        let empty = UILabel()
        empty.text = L10n.text("没有匹配项")
        empty.textAlignment = .center
        empty.textColor = .secondaryLabel
        list.backgroundView = empty

        let dismiss = UIButton(type: .close)
        dismiss.accessibilityLabel = mode == .archived ? L10n.text("返回会话列表") : L10n.text("关闭命令面板")
        dismiss.addAction(UIAction { [weak self] _ in self?.close(nil) }, for: .touchUpInside)
        let header = UIStackView(arrangedSubviews: [field, dismiss])
        header.spacing = 8
        remoteStatus.font = .preferredFont(forTextStyle: .footnote)
        remoteStatus.textColor = .secondaryLabel
        remoteStatus.numberOfLines = 0
        remoteStatus.isHidden = true
        let body = UIStackView(arrangedSubviews: [list, remoteStatus])
        body.axis = .vertical
        for child in [header, body] {
            child.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(child)
        }
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: safe.topAnchor, constant: 14),
            header.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 16),
            header.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -16),
            body.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 8),
            body.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 12),
            body.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -12),
            body.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor)
        ])
        let cell = UICollectionView.CellRegistration<UICollectionViewListCell, String> { [weak self] cell, _, id in
            guard let row = self?.displays[id] else { return }
            var content = cell.defaultContentConfiguration()
            content.text = row.title
            content.secondaryText = [row.detail, row.shortcut].compactMap { $0 }.joined(separator: "    ")
            content.textProperties.color = row.enabled ? .label : .tertiaryLabel
            cell.contentConfiguration = content
            cell.accessories = row.checked ? [.checkmark()] : []
            if row.enabled { cell.accessibilityTraits.remove(.notEnabled) }
            else { cell.accessibilityTraits.insert(.notEnabled) }
        }
        source = UICollectionViewDiffableDataSource(collectionView: list) { list, index, id in
            list.dequeueConfiguredReusableCell(using: cell, for: index, item: id)
        }
        if searchesConversations {
            remoteBrowsers = workspace.lists.visible.filter {
                !$0.isPreview && workspace.windowStore.directory.isConnected($0.peer)
            }.map { original in
                let browser = ConversationBrowserModel(client: remoteClient, peer: original.peer)
                browser.context = original.context
                browser.runtimes = original.runtimes
                return browser
            }
            for browser in remoteBrowsers {
                browser.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &remoteObservations)
            }
        }
        if mode == .archived { search() }
        refresh()
        observation = workspace.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        field.becomeFirstResponder()
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        if isBeingDismissed {
            requests.forEach { $0.cancel() }
            remoteBrowsers.first?.client.close()
        }
    }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.scheduled = false
            self.refresh()
        }
    }

    @objc private func queryChanged() {
        search()
        refresh(resetSelection: true)
    }

    private func search() {
        requests.forEach { $0.cancel() }
        let query = query
        let archived = mode == .archived
        archiveFailures.removeAll()
        for browser in remoteBrowsers { browser.query = query }
        guard archived || !query.isEmpty else { requests = []; return }
        requests = remoteBrowsers.map { browser in
            Task { [weak self] in
                let work = await ProblemStore.shared.begin()
                do {
                    if !query.isEmpty { try await Task.sleep(for: .milliseconds(220)) }
                    if archived, !browser.loaded {
                        let snapshot = try await browser.client.application(browser.peer, operation: .configurationWrite) {
                            try $0.showArchivedConversations(archived: true)
                        }
                        try Task.checkCancellation()
                        browser.apply(snapshot)
                        ProblemStore.shared.recover(key: "archived-list", origin: .device(browser.peer), work: work)
                    }
                    if !query.isEmpty { await browser.runSearch() }
                } catch {
                    guard !Task.isCancelled else { return }
                    self?.archiveFailures.insert(browser.peer)
                    self?.scheduleRefresh()
                    browser.report(error, "已归档会话", work: work, key: "archived-list")
                }
            }
        }
    }

    private var remoteItems: [PaletteItem] {
        guard mode == .archived || !query.isEmpty else { return [] }
        let sections = remoteBrowsers.flatMap { browser in
            // Active palette searches receive the matched rows before any directory snapshot.
            let fallback = ConversationBrowserPreferences(grouping: .none, runtimeId: nil, project: .all, groupSort: .activity, initiator: .all)
            return browser.projectedSections(presentation: browser.preferences == nil ? fallback : nil,
                inScope: true, archived: mode == .archived, searching: !query.isEmpty, query: query)
        }
        let rows = sections.flatMap { section -> [DeviceRow] in
            guard let current = workspace.lists.browser(section.browser.peer) else { return [] }
            return section.projectedRows.map { DeviceRow(browser: current, listed: $0) }
        }.sorted { createdDescending($0.listed.conversation, $1.listed.conversation, tie: ($0.peer, $1.peer)) }
        let items = workspace.conversationPaletteItems(rows)
        guard mode == .archived, query.isEmpty else { return items }
        let pages = sections.compactMap { section -> PaletteItem? in
            let browser = section.browser, group = section.group
            guard group.loaded < group.total else { return nil }
            let enabled = !browser.loadingGroups.contains(group.key)
            let title = browser.pageErrors[group.key] == nil ? L10n.text("加载更多会话") : L10n.text("重试")
            return PaletteItem(id: "page/\(browser.peer)/\(group.key)", title: title,
                               detail: L10n.text("{0}，{1}", workspace.lists.deviceName(browser.peer), browser.groupTitle(group)),
                               enabled: enabled, keepOpen: true) { browser.loadMore(group.key) }
        }
        return items + pages
    }

    private func refresh(resetSelection: Bool = false) {
        let query = query
        var candidates = workspace.paletteItems(mode)
        if mode == .commands, !query.isEmpty { candidates += workspace.paletteItems(.conversations) }
        var titles: [PaletteItem] = [], aliases: [PaletteItem] = []
        for item in candidates {
            if query.isEmpty || item.title.localizedCaseInsensitiveContains(query) { titles.append(item) }
            else if (item.aliases + [item.detail ?? ""]).contains(where: { $0.localizedCaseInsensitiveContains(query) }) {
                aliases.append(item)
            }
        }
        var seen = Set<String>()
        let shown = (titles + aliases + remoteItems).filter { seen.insert($0.id).inserted }
        let busy = remoteBrowsers.contains { browser in
            if archiveFailures.contains(browser.peer) { return false }
            if mode == .archived, !browser.loaded { return true }
            if case .pending = browser.search { return !query.isEmpty }
            return false
        }
        let failed = !archiveFailures.isEmpty || (!query.isEmpty && remoteBrowsers.contains { browser in
            if case .failed = browser.search { return true }
            return false
        })
        remoteStatus.text = busy ? L10n.text("正在搜索设备…") : (failed ? L10n.text("部分设备未能返回会话") : nil)
        remoteStatus.isHidden = remoteStatus.text == nil
        let ids = shown.map(\.id)
        let selected = list.indexPathsForSelectedItems?.first.flatMap { source.itemIdentifier(for: $0) }
        let old = source.snapshot()
        let next = Dictionary(uniqueKeysWithValues: shown.map { ($0.id, Display($0)) })
        items = Dictionary(uniqueKeysWithValues: shown.map { ($0.id, $0) })
        if next != displays || old.itemIdentifiers != ids {
            var snapshot = NSDiffableDataSourceSnapshot<Int, String>()
            snapshot.appendSections([0])
            snapshot.appendItems(ids)
            snapshot.reconfigureItems(ids.filter { displays[$0] != nil && displays[$0] != next[$0] })
            displays = next
            source.apply(snapshot, animatingDifferences: false)
        }
        list.backgroundView?.isHidden = !ids.isEmpty || !remoteStatus.isHidden
        if !resetSelection, let selected, next[selected]?.enabled == true {
            list.selectItem(at: source.indexPath(for: selected), animated: false, scrollPosition: [])
        } else {
            let checked = mode == .tabs && query.isEmpty ? shown.first { $0.enabled && $0.checked } : nil
            let target = checked ?? shown.first(where: \.enabled)
            list.selectItem(at: target.flatMap { source.indexPath(for: $0.id) }, animated: false, scrollPosition: .centeredVertically)
        }
    }

    override var keyCommands: [UIKeyCommand]? {
        let bindings: [(String, Selector, String)] = [
            (UIKeyCommand.inputDownArrow, #selector(nextRow), L10n.text("下一项")),
            (UIKeyCommand.inputUpArrow, #selector(previousRow), L10n.text("上一项")),
            (UIKeyCommand.inputEscape, #selector(cancel), L10n.text("关闭命令面板"))
        ]
        var keys = bindings.map { input, action, title in
            let key = UIKeyCommand(title: title, action: action, input: input, modifierFlags: [])
            key.wantsPriorityOverSystemBehavior = field.markedTextRange == nil
            return key
        }
        for (command, action) in [(WorkspaceCommand.commandPalette, #selector(commands)), (.openConversation, #selector(conversations))] {
            if let shortcut = command.shortcut { keys.append(command.keyCommand(shortcut, action: action)) }
            if let alias = command.alternateShortcut { keys.append(command.keyCommand(alias, action: action)) }
        }
        return keys
    }

    @objc private func commands() { toggle(.commands, command: .commandPalette) }
    @objc private func conversations() { toggle(.conversations, command: .openConversation) }
    private func toggle(_ target: PaletteMode, command: WorkspaceCommand) {
        if mode == target { close(nil) }
        else { close { [workspace] in workspace.perform(command) } }
    }

    @objc private func cancel() { close(nil) }
    @objc private func nextRow() { move(1) }
    @objc private func previousRow() { move(-1) }
    private func move(_ delta: Int) {
        let enabled = source.snapshot().itemIdentifiers.filter { items[$0]?.enabled == true }
        guard !enabled.isEmpty else { return }
        let selected = list.indexPathsForSelectedItems?.first.flatMap { source.itemIdentifier(for: $0) }
        let index = selected.flatMap { enabled.firstIndex(of: $0) } ?? (delta > 0 ? -1 : 0)
        let target = enabled[(index + delta + enabled.count) % enabled.count]
        list.selectItem(at: source.indexPath(for: target), animated: false, scrollPosition: .centeredVertically)
    }
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if textField.markedTextRange == nil, let path = list.indexPathsForSelectedItems?.first { choose(path) }
        return false
    }
    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        source.itemIdentifier(for: indexPath).flatMap { items[$0] }?.enabled == true
    }
    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) { choose(indexPath) }
    private func choose(_ path: IndexPath) {
        guard let id = source.itemIdentifier(for: path), let item = items[id], item.enabled else { return }
        if item.keepOpen { item.action() }
        else { close(item.action) }
    }
}
