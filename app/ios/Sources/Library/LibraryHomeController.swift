import UIKit
import Combine

/// The library page of Settings: pick the host, then a resource kind or the import.
final class LibraryHomeController: DeviceSettingsListController {
    private let library: LibraryService
    private let close: () -> Void
    private var wasConnected: Bool?

    init(library: LibraryService, close: @escaping () -> Void) {
        self.library = library
        self.close = close
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("资源库")
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        addSettingsDoneButton(close)
        library.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        library.directory.objectWillChange.sink { [weak self] in
            self?.scheduleRefresh()
            self?.connectionChanged()
        }.store(in: &subscriptions)
        let refresh = UIRefreshControl()
        refresh.addAction(UIAction { [weak self] _ in self?.reload(manual: true) }, for: .valueChanged)
        list.refreshControl = refresh
        refreshRows()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        (splitViewController as? SettingsViewController)?.updateLibraryDismissal()
        scheduleRefresh()
        if let peer = library.peer { library.watch(peer) }
        if let peer = library.peer, library.catalog(peer) == nil, !library.devices.state(peer).refreshing { reload() }
    }

    private func connectionChanged() {
        guard let peer = library.peer else { return }
        let connected = library.directory.isConnected(peer)
        defer { wasConnected = connected }
        if connected, wasConnected == false, !library.devices.state(peer).refreshing { reload() }
    }

    private func reload(manual: Bool = false) {
        guard let peer = library.peer else { list.refreshControl?.endRefreshing(); return }
        Task { [weak self] in
            await self?.library.refresh(peer)
            self?.list.refreshControl?.endRefreshing()
        }
    }

    override func sections() -> [(String, [Row])] {
        let peers = library.directory.peers
        guard let peer = library.peer else {
            return [("", [Row(id: "none", title: L10n.text("没有可用的设备"), detail: L10n.text("在“设备”中配对一台主机后，可以管理它的资源库。"))])]
        }
        let directory = library.directory
        let state = library.devices.state(peer)
        let connected = directory.isConnected(peer)
        let catalog = state.catalog
        var device = Row(id: "device", title: directory.deviceName(peer), detail: connected ? directory.status(peer) : L10n.text("{0}，{1}", directory.status(peer), catalog == nil ? L10n.text("资源库不可用") : L10n.text("显示上次读取的内容")))
        device.symbol = connected ? "laptopcomputer" : "laptopcomputer.slash"
        device.choice = peers.count > 1
        var devices = device.choice || !connected ? [device] : []
        if let failure = state.failure {
            devices.append(Row(id: "failure", title: L10n.text("无法读取资源库"), detail: failure))
            devices.append(Row(id: "retry", title: L10n.text("重试"), enabled: !state.refreshing, action: true))
        } else if catalog == nil, connected, state.refreshing {
            devices.append(Row(id: "loading", title: L10n.text("正在读取资源库…")))
        }
        var result = [(L10n.text("设备"), devices)]
        let usable = catalog != nil
        result.append((L10n.text("资源"), LibraryKind.allCases.map { kind in
            var detail: String?
            if let catalog {
                let count = catalog.items(of: kind).count
                let attention = catalog.attentionCount(kind)
                if attention > 0 {
                    detail = L10n.text("{0} 项，{1} 项需处理", count, attention)
                } else {
                    detail = count == 1 ? L10n.text("1 项") : L10n.text("{value} 项", count)
                }
            }
            return Row(id: "kind:" + kind.rawValue, title: kind.title, detail: detail, symbol: kind.symbol, enabled: usable, disclosure: true)
        }))
        let unmanaged = catalog?.unmanaged.count ?? 0
        result.append(("", [
            Row(id: "rules", title: L10n.text("装配规则"), detail: L10n.text("按条件决定会话加载哪些资源"), symbol: "slider.horizontal.3", enabled: usable && connected, disclosure: true),
            Row(id: "import", title: L10n.text("从代理导入"), detail: usable ? L10n.text("{value} 项未托管", unmanaged) : nil,
                symbol: "square.and.arrow.down", enabled: usable && connected, disclosure: true)
        ]))
        return result
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard id == "device" else { return [] }
        let directory = library.directory
        return directory.peers.map { contact in
            UIAction(title: directory.deviceName(contact.peerId), state: contact.peerId == library.peer ? .on : .off) { [weak self] _ in
                guard let self, contact.peerId != self.library.peer else { return }
                self.library.selectedPeer = contact.peerId
                self.reload()
                self.scheduleRefresh()
            }
        }
    }

    override func select(_ id: String) {
        guard let peer = library.peer else { return }
        if id == "retry" { reload(manual: true); return }
        if id == "rules" {
            navigationController?.pushViewController(LibraryRulesController(library: library, peer: peer, close: close), animated: true)
        } else if id == "import" {
            navigationController?.pushViewController(LibraryImportController(library: library, peer: peer, close: close), animated: true)
        } else if id.hasPrefix("kind:"), let kind = LibraryKind(rawValue: String(id.dropFirst(5))) {
            navigationController?.pushViewController(LibraryListController(library: library, peer: peer, kind: kind, close: close), animated: true)
        }
    }
}
