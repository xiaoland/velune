import UIKit
import Combine

/// One assembly rule: a name, what it does, the conditions it applies under, and the resources it affects.
final class LibraryRuleController: DeviceSettingsListController {
    private let library: LibraryService
    private let peer: String
    private let original: AssemblyRule
    private let isNew: Bool
    private let nameField = UITextField()
    private let projectField = UITextField()
    private lazy var saveButton = UIBarButtonItem(title: L10n.text("保存"), primaryAction: UIAction { [weak self] _ in self?.save() })
    private lazy var deleteButton = UIBarButtonItem(systemItem: .trash, primaryAction: UIAction { [weak self] _ in self?.confirmDelete() })
    private var draft: AssemblyRule
    private(set) var working = false
    var hasUnsavedChanges: Bool { !isMovingFromParent && draft != original }
    private var failure: String?

    init(library: LibraryService, peer: String, rule: AssemblyRule?) {
        self.library = library
        self.peer = peer
        isNew = rule == nil
        original = rule ?? AssemblyRule(
            id: UUID().uuidString, name: "", condition: AssemblyCondition(project: nil, agentKind: nil, provider: nil, model: nil, device: nil),
            effect: .enable, templateIds: [])
        draft = original
        super.init(nibName: nil, bundle: nil)
        title = rule == nil ? L10n.text("新建装配规则") : L10n.text("装配规则")
    }

    required init?(coder: NSCoder) { fatalError() }

    private var catalog: LibraryCatalog? { library.catalog(peer) }
    private var connected: Bool { library.directory.isConnected(peer) }
    private var kinds: [String] { var seen = Set<String>(); return (catalog?.runtimes ?? []).map(\.kind).filter { seen.insert($0).inserted } }
    private var valid: Bool { !draft.name.trimmingCharacters(in: .whitespaces).isEmpty && !draft.templateIds.isEmpty }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.hidesBackButton = true
        navigationItem.leftBarButtonItem = UIBarButtonItem(title: L10n.text("返回"), image: UIImage(systemName: "chevron.backward"),
                                                           primaryAction: UIAction { [weak self] _ in self?.leave() })
        saveButton.style = .done
        navigationItem.rightBarButtonItems = isNew ? [saveButton] : [saveButton, deleteButton]
        configure(nameField, label: L10n.text("规则名称"), value: draft.name)
        configure(projectField, label: L10n.text("项目路径（可选）"), value: draft.condition.project)
        nameField.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.draft.name = self.nameField.text ?? ""
            self.updateControls()
        }, for: .editingChanged)
        projectField.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            let path = (self.projectField.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            self.draft.condition.project = path.isEmpty ? nil : path
            self.updateControls()
        }, for: .editingChanged)
        library.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        library.directory.objectWillChange.sink { [weak self] in
            DispatchQueue.main.async { [weak self] in
                self?.updateControls()
                self?.scheduleRefresh()
            }
        }.store(in: &subscriptions)
        updateControls()
        refreshRows()
    }

    private func kindName(_ kind: String) -> String { catalog?.runtimes.first { $0.kind == kind }?.name ?? kind }

    private func selectKind(_ kind: String?) {
        guard draft.condition.agentKind != kind else { return }
        change { $0.condition.agentKind = kind; $0.condition.model = nil }
    }

    private func chooseModel() {
        let condition = draft.condition
        let runtime = catalog?.runtimes.first { runtime in
            if let target = condition.runtimeId { return target == runtime.id }
            return runtime.kind == condition.agentKind
        }
        let picker = LibraryRuleModelPicker(library: library, peer: peer, runtime: runtime?.id, selected: condition.model) { [weak self] model in
            self?.change { $0.condition.model = model }
        }
        navigationController?.pushViewController(picker, animated: true)
    }

    private func change(_ edit: (inout AssemblyRule) -> Void) {
        edit(&draft)
        updateControls()
        scheduleRefresh()
    }

    private func configure(_ field: UITextField, label: String, value: String?) {
        field.placeholder = label
        field.accessibilityLabel = label
        field.text = value
        field.font = .preferredFont(forTextStyle: .body)
        field.adjustsFontForContentSizeCategory = true
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.clearButtonMode = .whileEditing
        field.returnKeyType = .done
        field.addAction(UIAction { [weak field] _ in field?.resignFirstResponder() }, for: .editingDidEndOnExit)
    }

    override func field(for id: String) -> UITextField? {
        switch id {
        case "name": nameField
        case "project": projectField
        default: nil
        }
    }

    private func updateControls() {
        saveButton.isEnabled = connected && valid && draft != original && !working
        deleteButton.isEnabled = connected && !working
        navigationItem.leftBarButtonItem?.isEnabled = !working
        list.isUserInteractionEnabled = !working
        (splitViewController as? SettingsViewController)?.updateLibraryDismissal()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        if isMovingFromParent { (splitViewController as? SettingsViewController)?.updateLibraryDismissal() }
    }

    override func sections() -> [(String, [Row])] {
        let condition = draft.condition
        var modelRows: [Row] = []
        if condition.agentKind != nil || condition.runtimeId != nil || condition.model != nil {
            modelRows = [Row(id: "model", title: L10n.text("模型"), detail: condition.model ?? L10n.text("不限"), disclosure: true)]
        }
        let target = condition.runtimeId.map { id in catalog?.runtimes.first { $0.id == id }?.name ?? id }
        var conditionRows = [
            Row(id: "kind", title: L10n.text("代理"), detail: target ?? condition.agentKind.map(kindName) ?? L10n.text("不限"), choice: target == nil),
        ] + modelRows + [
            Row(id: "project", title: ""),
        ]
        // Provider and device conditions are kept as the host stored them; they are set from the desktop.
        if let provider = condition.provider { conditionRows.append(Row(id: "provider", title: L10n.text("提供商：{value}", provider), enabled: false)) }
        if let device = condition.device { conditionRows.append(Row(id: "device", title: L10n.text("设备：{value}", device), enabled: false)) }
        var result: [(String, [Row])] = []
        var definition = [
            Row(id: "name", title: ""),
            Row(id: "effect", title: L10n.text("效果"), detail: draft.effect.title, choice: true),
        ]
        if !connected {
            definition.append(Row(id: "offline", title: L10n.text("设备离线，连接后可保存"), symbol: "wifi.slash", enabled: false))
        } else if let failure {
            definition.append(Row(id: "failure", title: failure, symbol: "exclamationmark.triangle", enabled: false))
        }
        result.append(("", definition))
        result.append((L10n.text("条件"), conditionRows))
        result.append((L10n.text("影响的资源"), (catalog?.items ?? []).map { item in
            Row(id: "t:" + item.id, title: item.name, detail: item.kind.title, checked: draft.templateIds.contains(item.id))
        }))
        return result
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        switch id {
        case "effect":
            return [AssemblyEffect.enable, .disable].map { effect in
                UIAction(title: effect.title, state: draft.effect == effect ? .on : .off) { [weak self] _ in self?.change { $0.effect = effect } }
            }
        case "kind":
            guard draft.condition.runtimeId == nil else { return [] }
            let any = UIAction(title: L10n.text("不限"), state: draft.condition.agentKind == nil ? .on : .off) { [weak self] _ in
                self?.selectKind(nil)
            }
            return [any] + kinds.map { kind in
                UIAction(title: kindName(kind), state: draft.condition.agentKind == kind ? .on : .off) { [weak self] _ in
                    self?.selectKind(kind)
                }
            }
        default:
            return []
        }
    }

    override func select(_ id: String) {
        if id == "model" { chooseModel(); return }
        guard id.hasPrefix("t:") else { return }
        let templateID = String(id.dropFirst(2))
        change {
            if let index = $0.templateIds.firstIndex(of: templateID) { $0.templateIds.remove(at: index) } else { $0.templateIds.append(templateID) }
        }
    }

    private func leave() {
        guard draft != original else { navigationController?.popViewController(animated: true); return }
        let alert = UIAlertController(title: L10n.text("放弃未保存的修改？"), message: nil, preferredStyle: .alert)
        if saveButton.isEnabled { alert.addAction(UIAlertAction(title: L10n.text("保存"), style: .default) { [weak self] _ in self?.save() }) }
        alert.addAction(UIAlertAction(title: L10n.text("放弃修改"), style: .destructive) { [weak self] _ in
            self?.navigationController?.popViewController(animated: true)
        })
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        present(alert, animated: true)
    }

    private func confirmDelete() {
        let alert = UIAlertController(title: L10n.text("删除“{value}”？", original.name), message: nil, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("删除"), style: .destructive) { [weak self] _ in
            self?.run(L10n.text("删除装配规则")) { try await $0.deleteRule($1, id: $2.id) }
        })
        present(alert, animated: true)
    }

    private func save() {
        guard valid else { return }
        run(L10n.text("保存装配规则")) { try await $0.saveRule($1, $2) }
    }

    private func run(_ operation: String, _ action: @escaping (LibraryService, String, AssemblyRule) async throws -> Void) {
        guard connected, !working else { return }
        view.endEditing(true)
        working = true
        updateControls()
        failure = nil
        scheduleRefresh()
        Task { [weak self] in
            guard let self else { return }
            do {
                try await action(library, peer, draft)
                working = false
                navigationController?.popViewController(animated: true)
                return
            } catch {
                failure = L10n.text("无法{0}：{1}", operation, mobileError(error))
            }
            working = false
            updateControls()
            scheduleRefresh()
        }
    }
}
