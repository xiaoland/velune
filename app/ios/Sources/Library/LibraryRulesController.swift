import UIKit
import Combine

/// The rules that decide what each session loads, and what the running session actually loaded against them.
final class LibraryRulesController: DeviceSettingsListController {
    private let library: LibraryService
    private let peer: String
    private let close: () -> Void
    private var rules: [AssemblyRule]?
    private var loaded: [LoadedResource] = []
    private var failure: String?
    private var reading: Task<Void, Never>?

    init(library: LibraryService, peer: String, close: @escaping () -> Void) {
        self.library = library
        self.peer = peer
        self.close = close
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("装配规则")
    }

    required init?(coder: NSCoder) { fatalError() }
    deinit { reading?.cancel() }

    override func viewDidLoad() {
        super.viewDidLoad()
        addSettingsDoneButton(close)
        let add = UIBarButtonItem(systemItem: .add, primaryAction: UIAction { [weak self] _ in self?.edit(nil) })
        add.accessibilityLabel = L10n.text("新建装配规则")
        navigationItem.rightBarButtonItems = (navigationItem.rightBarButtonItems ?? []) + [add]
        // The catalog changes whenever the host's library does, so rules and the loaded view are read again with it.
        library.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        load()
    }

    private func load() {
        reading?.cancel()
        failure = nil
        scheduleRefresh()
        reading = Task { [weak self] in
            guard let self else { return }
            do {
                let rules = try await library.rules(peer)
                let loaded = try await library.loaded(peer)
                guard !Task.isCancelled else { return }
                self.rules = rules
                self.loaded = loaded
            } catch is CancellationError {
                return
            } catch {
                guard !Task.isCancelled else { return }
                failure = L10n.text("无法读取装配规则：{value}", mobileError(error))
            }
            scheduleRefresh()
        }
    }

    private func edit(_ rule: AssemblyRule?) {
        navigationController?.pushViewController(LibraryRuleController(library: library, peer: peer, rule: rule), animated: true)
    }

    private func kindName(_ kind: String) -> String {
        library.catalog(peer)?.runtimes.first { $0.kind == kind }?.name ?? kind
    }

    override func sections() -> [(String, [Row])] {
        var ruleRows: [Row] = []
        if let failure {
            ruleRows.append(Row(id: "failure", title: failure, enabled: false))
            ruleRows.append(Row(id: "retry", title: L10n.text("重试"), action: true))
        } else if rules == nil {
            ruleRows.append(Row(id: "loading", title: L10n.text("正在读取装配规则…"), enabled: false))
        }
        for rule in rules ?? [] {
            let count = rule.templateIds.count
            let resources = count == 1 ? L10n.text("1 项资源") : L10n.text("{value} 项资源", count)
            ruleRows.append(Row(
                id: "rule:" + rule.id, title: rule.name,
                detail: L10n.text("{0}：{1}", rule.effect.title, rule.condition.summary(kindName: kindName)) + L10n.text("，") + resources,
                disclosure: true))
        }
        if failure == nil, rules?.isEmpty == true {
            ruleRows.append(Row(id: "empty", title: L10n.text("还没有装配规则"), enabled: false))
        }
        ruleRows.append(Row(id: "help", title: L10n.text("规则说明"), symbol: "info.circle", action: true))
        if rules == nil || (failure != nil && loaded.isEmpty) { return [("", ruleRows)] }
        var loadedRows = loaded.map { item in
            Row(id: "loaded:" + item.templateId, title: item.name,
                detail: ([item.stateText, item.sourceText(rules: rules ?? []), item.mismatchText, item.note.map { L10n.text($0) }].compactMap { $0 }).joined(separator: "\n"))
        }
        if loadedRows.isEmpty { loadedRows = [Row(id: "loaded-empty", title: L10n.text("没有受规则影响的资源"), enabled: false)] }
        return [("", ruleRows), (L10n.text("当前会话的资源"), loadedRows)]
    }

    override func select(_ id: String) {
        if id == "retry" { load(); return }
        if id == "help" {
            let alert = UIAlertController(title: L10n.text("规则说明"), message: L10n.text("条件越具体的规则越优先，条件同样具体时优先停用。\n\n轻点当前会话的资源可手动覆盖规则，再点一次即可撤销。"), preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: L10n.text("好"), style: .default))
            present(alert, animated: true)
            return
        }
        if id.hasPrefix("loaded:"), let item = loaded.first(where: { "loaded:" + $0.templateId == id }) {
            let enabled: Bool? = item.source == .manual ? nil : !item.intended
            Task { [weak self] in
                guard let self else { return }
                do {
                    try await library.setOverride(peer, templateId: item.templateId, enabled: enabled)
                    load()
                } catch {
                    failure = L10n.text("无法读取装配规则：{value}", mobileError(error))
                    scheduleRefresh()
                }
            }
            return
        }
        guard id.hasPrefix("rule:") else { return }
        let ruleID = String(id.dropFirst(5))
        if let rule = rules?.first(where: { $0.id == ruleID }) { edit(rule) }
    }
}
