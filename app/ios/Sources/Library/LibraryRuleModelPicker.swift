import Combine
import UIKit

/// One catalog belongs to one open picker. A late reply must not change a different agent's rule.
final class LibraryRuleModelPicker: DeviceSettingsListController, UISearchResultsUpdating {
    private let library: LibraryService
    private let peer: String
    private let runtime: String?
    private let selected: String?
    private let choose: (String?) -> Void
    private let search = UISearchController(searchResultsController: nil)
    private var options: [(id: String, name: String)]?
    private var catalog: RuntimeModelCatalog?
    private var transportFailure: String?
    private var observation: AnyCancellable?
    private var request = UUID()

    init(library: LibraryService, peer: String, runtime: String?, selected: String?, choose: @escaping (String?) -> Void) {
        self.library = library
        self.peer = peer
        self.runtime = runtime
        self.selected = selected
        self.choose = choose
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("模型")
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        definesPresentationContext = true
        search.obscuresBackgroundDuringPresentation = false
        search.searchBar.placeholder = L10n.text("搜索模型或 ID")
        search.searchResultsUpdater = self
        navigationItem.searchController = search
        navigationItem.hidesSearchBarWhenScrolling = false
        observation = library.modelChanges.sink { [weak self] changed in
            guard let self, changed == peer else { return }
            load(mode: .observe)
        }
        library.watch(peer)
        load()
    }

    private func load(mode: RuntimeModelReadMode = .automatic) {
        guard let runtime else {
            transportFailure = L10n.text("所选代理不可用。")
            refreshRows()
            return
        }
        let id = UUID()
        request = id
        refreshRows()
        Task { [weak self, library, peer] in
            do {
                let observation = try await library.models(peer, runtime: runtime, mode: mode)
                guard let self, request == id else { return }
                catalog = observation
                transportFailure = nil
                // Different catalog entries can refer to the same agent model ID.
                var seen = Set<String>()
                options = observation.lastGood?.models.compactMap(\.option).filter { seen.insert($0.id).inserted }
            } catch {
                guard let self, request == id else { return }
                transportFailure = L10n.text("无法读取模型目录：{value}", mobileError(error))
            }
            self?.scheduleRefresh()
        }
    }

    func updateSearchResults(for searchController: UISearchController) {
        scheduleRefresh()
    }

    override func sections() -> [(String, [Row])] {
        let query = (search.searchBar.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        var rows = query.isEmpty ? [Row(id: "any", title: L10n.text("不限"), checked: selected == nil)] : []
        if let selected, options?.contains(where: { $0.id == selected }) != true,
           query.isEmpty || selected.localizedCaseInsensitiveContains(query) {
            rows.append(Row(id: "model/" + selected, title: selected, checked: true))
        }
        let caption = transportFailure ?? (catalog == nil ? L10n.text("尚未读取模型目录") : catalog?.caption)
        let failed = transportFailure != nil || catalog?.failure != nil
        if let caption {
            rows.append(Row(id: "status", title: caption, symbol: failed ? "exclamationmark.triangle" : nil,
                            enabled: false, busy: !failed && catalog?.attempt != nil))
            if failed && runtime != nil { rows.append(Row(id: "retry", title: L10n.text("重试"), action: true)) }
        }
        if let options {
            for model in options where query.isEmpty || model.id.localizedCaseInsensitiveContains(query) || model.name.localizedCaseInsensitiveContains(query) {
                rows.append(Row(id: "model/" + model.id, title: model.name, detail: model.id == model.name ? nil : model.id,
                                checked: selected == model.id))
            }
            if rows.isEmpty {
                rows.append(Row(id: "none", title: L10n.text("没有匹配的模型"), enabled: false))
            }
        }
        return [("", rows)]
    }

    override func select(_ id: String) {
        if id == "retry" { load(mode: .refresh); return }
        guard id == "any" || id.hasPrefix("model/") else { return }
        choose(id == "any" ? nil : String(id.dropFirst("model/".count)))
        // An active search presents its own controller. UIKit skips a simultaneous navigation pop.
        if search.isActive {
            search.dismiss(animated: false) { [weak self] in self?.finishSelection() }
        } else {
            finishSelection()
        }
    }

    private func finishSelection() {
        guard let navigationController, navigationController.topViewController === self else { return }
        navigationController.popViewController(animated: true)
    }
}
