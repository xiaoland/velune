import UIKit
import Combine

/// The resources of one kind on one host, each with its sync summary.
final class LibraryListController: DeviceSettingsListController {
    private let library: LibraryService
    private let peer: String
    private let kind: LibraryKind
    private let close: () -> Void
    private var failure: String?
    private var deleting = Set<String>()
    private var deleteFailures: [String: String] = [:]

    init(library: LibraryService, peer: String, kind: LibraryKind, close: @escaping () -> Void) {
        self.library = library
        self.peer = peer
        self.kind = kind
        self.close = close
        super.init(nibName: nil, bundle: nil)
        title = kind.title
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        addSettingsDoneButton(close)
        navigationItem.rightBarButtonItems = (navigationItem.rightBarButtonItems ?? []) + [
            UIBarButtonItem(systemItem: .add, primaryAction: UIAction(title: kind.editorTitle(creating: true)) { [weak self] _ in self?.create() })
        ]
        library.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        library.directory.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        let refresh = UIRefreshControl()
        refresh.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            Task { await self.library.refresh(self.peer); self.list.refreshControl?.endRefreshing() }
        }, for: .valueChanged)
        list.refreshControl = refresh
        refreshRows()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        (splitViewController as? SettingsViewController)?.updateLibraryDismissal()
        scheduleRefresh()
    }

    override func sections() -> [(String, [Row])] {
        let state = library.devices.state(peer)
        var banner: [Row] = []
        let connected = library.directory.isConnected(peer)
        if !connected {
            banner.append(Row(id: "offline", title: L10n.text("设备未连接"), detail: L10n.text("显示上次读取的内容，连接后会自动更新。"), symbol: "wifi.slash"))
        }
        if connected, let failure = state.failure {
            banner.append(Row(id: "failure", title: L10n.text("无法读取资源库"), detail: failure))
            banner.append(Row(id: "retry", title: L10n.text("重试"), enabled: !state.refreshing, action: true))
        }
        let catalog = state.catalog
        var rows: [Row] = []
        let drafts = library.edits.unsavedKeys(peer: peer)
        for item in catalog?.items(of: kind) ?? [] {
            let summary = catalog?.summary(item.id) ?? .notEnabled
            let unsaved = drafts.contains(.template(peer, item.id))
            var detail = summary.title
            if summary == .synced || summary == .pending, let catalog {
                let count = catalog.runtimes.filter { catalog.state(item.id, $0.id).isEnabled }.count
                detail = count == 1 ? L10n.text("{0}，已启用于 1 个代理", summary.title)
                    : L10n.text("{0}，已启用于 {1} 个代理", summary.title, count)
            }
            if unsaved { detail = L10n.text("{0}，已修改", detail) }
            if let deleteFailure = deleteFailures[item.id] { detail += "\n" + deleteFailure }
            let available = connected || library.session(.template(peer, item.id)) != nil
            var row = Row(id: item.id, title: item.name, detail: detail, symbol: summary.symbol, enabled: available, disclosure: available)
            row.busy = deleting.contains(item.id)
            rows.append(row)
            if deleteFailures[item.id] != nil {
                rows.append(Row(id: "retry-delete/" + item.id, title: L10n.text("重试删除"), enabled: connected && !deleting.contains(item.id), action: true, destructive: true))
            }
        }
        if library.edits.isDirty(.new(peer, kind)) {
            let name = library.edits[.new(peer, kind)]?.draft.name ?? ""
            rows.append(Row(id: "draft", title: name.isEmpty ? L10n.text("未命名") : name, detail: L10n.text("草稿"), symbol: "square.and.pencil", disclosure: true))
        }
        if rows.isEmpty {
            let text = catalog == nil ? (state.refreshing ? L10n.text("正在读取资源库…") : L10n.text("资源库不可用")) : L10n.text("此分类还没有资源")
            rows.append(Row(id: "empty", title: text))
        }
        return banner.isEmpty ? [("", rows)] : [("", banner), (kind.title, rows)]
    }

    override func swipe(_ id: String) -> UISwipeActionsConfiguration? {
        guard library.directory.isConnected(peer), let item = library.catalog(peer)?.item(id), !library.isWorking(peer) else { return nil }
        let delete = UIContextualAction(style: .destructive, title: L10n.text("删除")) { [weak self] _, _, done in
            self?.confirmDelete(item)
            done(true)
        }
        return UISwipeActionsConfiguration(actions: [delete])
    }

    private func confirmDelete(_ item: LibraryItem) {
        confirm(L10n.text("删除“{value}”？", item.name), message: L10n.text("各代理会保留已有原生内容，并停止从资源库同步。"), action: L10n.text("删除")) { [weak self] in
            self?.delete(item)
        }
    }

    private func delete(_ item: LibraryItem) {
        guard !deleting.contains(item.id) else { return }
        deleting.insert(item.id)
        deleteFailures[item.id] = nil
        refreshRows()
        Task {
            defer {
                deleting.remove(item.id)
                refreshRows()
            }
            do {
                try await library.delete(peer, id: item.id)
            } catch {
                deleteFailures[item.id] = mobileError(error)
            }
        }
    }

    private func create() {
        let key = LibraryEditKey.new(peer, kind)
        library.begin(key, LibrarySession(draft: LibraryDraft(kind: kind)))
        open(key)
    }

    private func open(_ key: LibraryEditKey) {
        navigationController?.pushViewController(LibraryEditorController(library: library, key: key, kind: kind, close: close), animated: true)
    }

    override func select(_ id: String) {
        switch id {
        case "retry": Task { await library.refresh(peer) }
        case "draft": open(.new(peer, kind))
        case "empty", "offline", "failure": break
        default:
            if id.hasPrefix("retry-delete/") {
                let itemID = String(id.dropFirst("retry-delete/".count))
                if let item = library.catalog(peer)?.item(itemID) { delete(item) }
            } else {
                open(.template(peer, id))
            }
        }
    }
}
