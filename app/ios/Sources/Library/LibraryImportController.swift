import UIKit
import Combine

/// Brings an agent's own unmanaged resources into the library, where Velune then keeps them in sync.
final class LibraryImportController: DeviceSettingsListController {
    private struct Candidate {
        let entry: LibraryUnmanaged
        let name: String
        let notes: [String]
        let clashes: Bool
        var id: String { entry.kind.rawValue + "/" + entry.path }
    }

    private let library: LibraryService
    private let peer: String
    private let close: () -> Void
    private var runtimeID: String?
    private var candidates: [Candidate]?
    private var chosen = Set<String>()
    private var result: String?
    private var failure: String?
    private var working = false
    private var reading: Task<Void, Never>?

    init(library: LibraryService, peer: String, close: @escaping () -> Void) {
        self.library = library
        self.peer = peer
        self.close = close
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("从代理导入")
        runtimeID = library.catalog(peer)?.runtimes.first?.id
    }

    required init?(coder: NSCoder) { fatalError() }
    deinit { reading?.cancel() }

    private var catalog: LibraryCatalog? { library.catalog(peer) }
    private var available: Set<String> { Set((candidates ?? []).filter { !$0.clashes }.map(\.id)) }

    override func viewDidLoad() {
        super.viewDidLoad()
        addSettingsDoneButton(close)
        library.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        load()
        refreshRows()
    }

    private func load() {
        reading?.cancel()
        candidates = nil
        chosen = []
        result = nil
        failure = nil
        guard let runtimeID, let catalog else { candidates = []; scheduleRefresh(); return }
        let entries = LibraryKind.allCases.flatMap { catalog.unmanaged(of: $0, runtime: runtimeID) }
        reading = Task { [weak self] in
            guard let self else { return }
            var list: [Candidate] = []
            do {
                for entry in entries {
                    let imported = try await self.library.importCandidate(self.peer, entry)
                    let name = imported.draft.name
                    list.append(Candidate(entry: entry, name: name, notes: imported.notes,
                                          clashes: self.catalog?.items(of: entry.kind).contains { $0.name == name } == true))
                }
            } catch is CancellationError { return }
            catch { self.failure = mobileError(error) }
            guard self.runtimeID == runtimeID else { return }
            self.candidates = list
            self.chosen = Set(list.filter { !$0.clashes && $0.notes.isEmpty }.map(\.id))
            self.scheduleRefresh()
        }
        scheduleRefresh()
    }

    override func sections() -> [(String, [Row])] {
        guard let catalog else { return [("", [Row(id: "unavailable", title: L10n.text("资源库不可用"))])] }
        let runtimeName = catalog.runtimes.first { $0.id == runtimeID }?.name
        var result: [(String, [Row])] = [(L10n.text("代理"), [
            Row(id: "runtime", title: L10n.text("代理"), detail: runtimeName ?? L10n.text("请先添加代理。"), enabled: !working, choice: catalog.runtimes.count > 1)])]
        for kind in LibraryKind.allCases {
            let group = (candidates ?? []).filter { $0.entry.kind == kind }
            guard !group.isEmpty else { continue }
            result.append((kind.title, group.map { candidate in
                let detail = candidate.clashes ? L10n.text("已有同名的“{value}”。请在代理内容列表逐项处理。", candidate.name)
                    : candidate.notes.isEmpty ? nil : L10n.text("无法带入：{value}", candidate.notes.map(L10n.diagnostic).joined(separator: L10n.text("；")))
                return Row(id: candidate.id, title: candidate.entry.path, detail: detail, enabled: !candidate.clashes && !working, toggle: chosen.contains(candidate.id))
            }))
        }
        var footer: [Row] = []
        if candidates?.isEmpty == true, failure == nil {
            footer.append(Row(id: "empty", title: L10n.text("没有可导入的内容")))
        } else if candidates == nil {
            footer.append(Row(id: "loading", title: L10n.text("正在读取代理内容…")))
        } else {
            footer.append(Row(id: "all", title: chosen == available ? L10n.text("全不选") : L10n.text("全选"), enabled: !available.isEmpty && !working, action: true))
            footer.append(Row(id: "commit", title: L10n.text("导入 {value} 项", chosen.count), enabled: !chosen.isEmpty && !working, action: true))
        }
        let status = failure ?? self.result ?? L10n.text("导入的内容会继续启用于该代理，并按资源库格式重写。")
        footer.append(Row(id: "status", title: status))
        result.append(("", footer))
        return result
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard id == "runtime" else { return [] }
        return (catalog?.runtimes ?? []).map { runtime in
            UIAction(title: runtime.name, state: runtime.id == runtimeID ? .on : .off) { [weak self] _ in
                guard let self, runtime.id != self.runtimeID else { return }
                self.runtimeID = runtime.id
                self.load()
            }
        }
    }

    override func toggle(_ id: String, _ on: Bool) {
        if on { chosen.insert(id) } else { chosen.remove(id) }
        scheduleRefresh()
    }

    override func select(_ id: String) {
        switch id {
        case "all": chosen = chosen == available ? [] : available; scheduleRefresh()
        case "commit": importChosen()
        default: break
        }
    }

    private func importChosen() {
        guard !working, let runtimeID else { return }
        let picked = (candidates ?? []).filter { chosen.contains($0.id) }
        working = true
        failure = nil
        scheduleRefresh()
        Task { [weak self] in
            guard let self else { return }
            var added = Set<String>()
            var problems: [String] = []
            for candidate in picked {
                do {
                    let outcome = try await self.library.adopt(self.peer, candidate.entry)
                    added.insert(candidate.id)
                    let catalog = self.catalog
                    if let detail = outcome.reports.issues.message(runtimeName: { catalog?.runtimeName($0) ?? $0 }) {
                        problems.append(L10n.text("{0}：{1}", candidate.entry.path, detail))
                    }
                } catch { problems.append(L10n.text("{0}：{1}", candidate.entry.path, mobileError(error))) }
            }
            self.working = false
            guard self.runtimeID == runtimeID else { return }
            self.result = ([L10n.text("已导入 {value} 项。", added.count)] + problems).joined(separator: "\n")
            self.candidates?.removeAll { added.contains($0.id) }
            self.chosen = []
            self.scheduleRefresh()
        }
    }
}
