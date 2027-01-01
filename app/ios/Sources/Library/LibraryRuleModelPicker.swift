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
    private var failure: String?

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
        load()
    }

    private func load() {
        guard let runtime else {
            failure = L10n.text("所选代理不可用。")
            refreshRows()
            return
        }
        failure = nil
        refreshRows()
        Task { [weak self, library, peer] in
            do {
                let models = try await library.models(peer, runtime: runtime)
                // Different catalog entries can refer to the same agent model ID.
                var seen = Set<String>()
                self?.options = models.compactMap(\.option).filter { seen.insert($0.id).inserted }
            } catch {
                self?.failure = L10n.text("无法读取模型目录：{value}", mobileError(error))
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
        if let failure {
            rows.append(Row(id: "failure", title: failure, symbol: "exclamationmark.triangle", enabled: false))
            if runtime != nil { rows.append(Row(id: "retry", title: L10n.text("重试"), action: true)) }
        } else if let options {
            for model in options where query.isEmpty || model.id.localizedCaseInsensitiveContains(query) || model.name.localizedCaseInsensitiveContains(query) {
                rows.append(Row(id: "model/" + model.id, title: model.name, detail: model.id == model.name ? nil : model.id,
                                checked: selected == model.id))
            }
            if options.isEmpty {
                rows.append(Row(id: "empty", title: L10n.text("代理未提供可选模型。"), enabled: false))
            } else if rows.isEmpty {
                rows.append(Row(id: "none", title: L10n.text("没有匹配的模型"), enabled: false))
            }
        } else {
            rows.append(Row(id: "loading", title: L10n.text("正在读取模型…"), enabled: false, busy: true))
        }
        return [("", rows)]
    }

    override func select(_ id: String) {
        if id == "retry" { load(); return }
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
