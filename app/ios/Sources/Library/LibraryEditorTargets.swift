import UIKit
import Combine

/// This page works with the saved resource. The editor keeps ownership of its draft and selection.
final class LibraryScopeController: DeviceSettingsListController {
    private let library: LibraryService
    private let key: LibraryEditKey
    private let originalName: String
    private let kind: LibraryKind
    private let close: () -> Void
    private let reloadFromHost: () -> Void
    private var message: String? { didSet { scheduleRefresh() } }
    private var peer: String { key.peer }
    private var session: LibrarySession? { library.session(key) }
    private var savedName: String { session?.saved.name ?? originalName }
    private var catalog: LibraryCatalog? { library.catalog(peer) }
    private var canChange: Bool { library.directory.isConnected(peer) && !library.isWorking(peer) }

    init(library: LibraryService, key: LibraryEditKey, saved: LibraryDraft, close: @escaping () -> Void, reload: @escaping () -> Void) {
        self.library = library
        self.key = key
        self.originalName = saved.name
        self.kind = saved.kind
        self.close = close
        self.reloadFromHost = reload
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("启用范围")
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        addSettingsDoneButton(close)
        library.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        library.directory.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }

    override func sections() -> [(String, [Row])] {
        var rows: [Row] = []
        if let message {
            rows.append(Row(id: "failure", title: message, symbol: "exclamationmark.triangle", enabled: false))
        }
        if !library.directory.isConnected(peer) {
            rows.append(Row(id: "offline", title: L10n.text("设备未连接"), detail: L10n.text("显示上次读取的内容"), symbol: "wifi.slash", enabled: false))
        } else if session?.isDirty == true {
            rows.append(Row(id: "dirty", title: L10n.text("启用时写入已保存的内容。"), symbol: "info.circle", enabled: false))
        }
        if let catalog, !catalog.runtimes.isEmpty {
            for runtime in catalog.runtimes {
                let state = catalog.state(key.id, runtime.id)
                let symbol = state.needsAttention ? "exclamationmark.triangle" : nil
                var enabled = canChange
                if case .unsupported = state { enabled = false }
                rows.append(Row(id: "agent/" + runtime.id, title: runtime.name, detail: state.title, symbol: symbol,
                                enabled: enabled, toggle: state.isEnabled, menu: enabled && (state.needsAttention || state == .pending)))
            }
        } else {
            rows.append(Row(id: "empty", title: catalog == nil ? L10n.text("资源库不可用") : L10n.text("还没有代理。"), enabled: false))
        }
        if kind == .instructions {
            rows.append(Row(id: "note", title: L10n.text("每个代理可以启用一份用户指令。"), enabled: false))
        }
        return [(savedName, rows)]
    }

    private func runtimeID(_ row: String) -> String? {
        guard row.hasPrefix("agent/") else { return nil }
        return String(row.dropFirst("agent/".count))
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard let runtimeID = runtimeID(id), let state = catalog?.state(key.id, runtimeID), canChange else { return [] }
        if state == .pending {
            return [UIAction(title: L10n.text("同步"), image: UIImage(systemName: "arrow.clockwise")) { [weak self] _ in
                self?.enable([runtimeID], overwrite: false)
            }]
        }
        guard state.needsAttention else { return [] }
        let dirty = session?.isDirty == true
        var items: [UIMenuElement] = []
        if case .drifted = state {
            items.append(UIAction(title: L10n.text("查看差异…"), image: UIImage(systemName: "doc.text.magnifyingglass")) { [weak self] _ in self?.review(runtimeID) })
            items.append(UIAction(title: L10n.text("用原生内容更新资源库…"), subtitle: dirty ? L10n.text("请先保存或还原修改。") : nil,
                                  attributes: dirty ? .disabled : []) { [weak self] _ in self?.take(runtimeID) })
        }
        var missing = false
        if case .missing = state { missing = true }
        items.append(UIAction(title: missing ? L10n.text("按资源库重新创建") : L10n.text("用资源库的内容覆盖")) { [weak self] _ in self?.resolve(runtimeID, .overwrite) })
        items.append(UIAction(title: L10n.text("不再同步，保留原生内容")) { [weak self] _ in self?.resolve(runtimeID, .unmanage) })
        return items
    }

    // MARK: Operations

    override func toggle(_ id: String, _ on: Bool) {
        guard let runtimeID = runtimeID(id), canChange else { return }
        if on { enable([runtimeID], overwrite: false); return }
        let name = catalog?.runtimeName(runtimeID) ?? runtimeID
        let alert = UIAlertController(title: L10n.text("在 {0} 上停用“{1}”？", name, savedName),
                                      message: L10n.text("选择保留或删除此代理中的原生内容。"), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("保留原生内容"), style: .default) { [weak self] _ in self?.resolve(runtimeID, .unmanage) })
        alert.addAction(UIAlertAction(title: L10n.text("删除原生内容"), style: .destructive) { [weak self] _ in self?.resolve(runtimeID, .remove) })
        present(alert, animated: true)
    }

    private func enable(_ runtimes: [String], overwrite: Bool) {
        guard canChange, !runtimes.isEmpty else { return }
        let id = key.id
        message = nil
        Task { [weak self] in
            guard let self else { return }
            do {
                let reports = try await self.library.apply(self.peer, id: id, runtimes: runtimes, overwrite: overwrite)
                let catalog = self.catalog
                let conflicts = reports.conflicts
                // A conflict is a question for the user, not a failure: it is retried only after they agree.
                let failures = reports.filter { report in
                    if case .conflict = report.outcome { return false }
                    return true
                }.issues.message { catalog?.runtimeName($0) ?? $0 }
                if let failures { self.message = failures }
                if !conflicts.isEmpty { self.confirmOverwrite(conflicts) }
            } catch {
                self.message = mobileError(error)
            }
        }
    }

    private func confirmOverwrite(_ conflicts: [(runtimeID: String, paths: [String])]) {
        let names = conflicts.map { L10n.text("{0}：{1}", catalog?.runtimeName($0.runtimeID) ?? $0.runtimeID, $0.paths.joined(separator: L10n.text("、"))) }.joined(separator: "\n")
        let alert = UIAlertController(title: L10n.text("覆盖已有原生内容？"), message: names, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("覆盖"), style: .destructive) { [weak self] _ in
            self?.enable(conflicts.map(\.runtimeID), overwrite: true)
        })
        present(alert, animated: true)
    }

    private func resolve(_ runtimeID: String, _ resolution: ResourceBindingResolution) {
        guard canChange else { return }
        let id = key.id
        message = nil
        Task { [weak self] in
            guard let self else { return }
            do {
                let receipt = try await self.library.resolve(self.peer, runtime: runtimeID, id: id, resolution)
                let catalog = self.catalog
                if let failures = receipt.reports.issues.message(runtimeName: { catalog?.runtimeName($0) ?? $0 }) { self.message = failures }
                if receipt.savedTemplate, self.session?.isDirty != true { self.reloadFromHost() }
            } catch {
                self.message = mobileError(error)
            }
        }
    }

    private func review(_ runtimeID: String) {
        let page = LibraryDriftController(library: library, peer: peer, id: key.id, name: savedName, runtimeID: runtimeID,
                                          runtimeName: catalog?.runtimeName(runtimeID) ?? runtimeID, canTake: session?.isDirty != true) { [weak self] choice in
            self?.navigationController?.popViewController(animated: true)
            switch choice {
            case .takeNative: self?.take(runtimeID)
            case .overwrite: self?.resolve(runtimeID, .overwrite)
            case .unmanage: self?.resolve(runtimeID, .unmanage)
            }
        }
        navigationController?.pushViewController(page, animated: true)
    }

    private func take(_ runtimeID: String) {
        guard session?.isDirty != true, canChange else { return }
        let id = key.id
        Task { [weak self] in
            guard let self else { return }
            do {
                let imported = try await self.library.nativeImport(self.peer, runtime: runtimeID, id: id)
                guard self.session?.isDirty != true else { return }
                let catalog = self.catalog
                let others = (catalog?.runtimes ?? []).filter { $0.id != runtimeID && (catalog?.state(id, $0.id).isEnabled ?? false) }.map(\.name)
                let update = others.isEmpty ? L10n.text("资源库中的版本将被替换。")
                    : L10n.text("资源库中的版本将被替换，并写入 {value}。", others.joined(separator: L10n.text("、")))
                let detail = ([update] + imported.notes.map(L10n.diagnostic)).joined(separator: "\n")
                let alert = UIAlertController(title: L10n.text("用 {0} 中的内容更新“{1}”？", catalog?.runtimeName(runtimeID) ?? runtimeID, self.savedName),
                                              message: detail, preferredStyle: .alert)
                alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
                alert.addAction(UIAlertAction(title: L10n.text("更新资源库"), style: .default) { [weak self] _ in self?.resolve(runtimeID, .takeNative) })
                self.present(alert, animated: true)
            } catch {
                self.message = mobileError(error)
            }
        }
    }
}
