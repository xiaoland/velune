import AppKit
import VeluneBindings

/// Catalog entries belong to one concrete CLI target or saved provider. A new target gets a new
/// controller, so a late reply cannot populate the wrong provider draft.
@MainActor final class SubscriptionModelsController: NSViewController {
    typealias Read = @MainActor (SubscriptionModelSource, @escaping (Result<[VeluneBindings.SubscriptionModel], Error>) -> Void) -> Void

    let source: SubscriptionModelSource
    private let read: Read
    private let existing: Set<String>
    private var entries: [String: SubscriptionModel] = [:]
    private var resolving = false
    private var detailFailure: String?
    private var lastSelection: [String] = []
    private var unresolved: [String] { choices.selected.filter { entries[$0]?.needsSelection == true } }
    private lazy var refresh = ToolButton(L10n.text("刷新")) { [weak self] in self?.fetch() }
    private lazy var choices = ModelChecklist(accessibilityLabel: L10n.text("订阅模型"),
                                             placeholder: L10n.text("搜索模型或 ID"), trailing: refresh)
    private var reading = false
    var selectionChanged: (() -> Void)?
    var isSaving = false {
        didSet {
            choices.isLocked = isSaving
            refresh.isEnabled = !reading && !resolving && !isSaving
        }
    }
    var canAdd: Bool { !reading && !choices.selected.isEmpty && unresolved.isEmpty }
    var summary: String {
        if !unresolved.isEmpty { return detailFailure ?? L10n.text("正在读取订阅模型…") }
        if !entries.isEmpty && entries.keys.allSatisfy(existing.contains) { return L10n.text("已添加全部订阅模型") }
        return canAdd ? choices.selectionSummary : ""
    }
    var drafts: [ProviderModelDraft] {
        choices.selected.map { key in
            var draft = ProviderModelDraft()
            draft.providerModelID = key
            if let name = entries[key]?.label, name != key { draft.nickname = name }
            if let levels = entries[key]?.reasoningLevels {
                draft.declaresReasoning = true
                draft.reasoningLevels = levels.joined(separator: ", ")
            }
            return draft
        }
    }

    init(store: DeviceStore, source: SubscriptionModelSource, existing: Set<String> = [], read: Read? = nil) {
        self.source = source
        self.existing = existing
        self.read = read ?? store.readSubscriptionModels
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = choices
        choices.selectionChanged = { [weak self] in
            guard let self else { return }
            guard choices.selected != lastSelection else { selectionChanged?(); return }
            lastSelection = choices.selected
            detailFailure = nil
            refresh.title = L10n.text("刷新")
            resolveSelection()
        }
        refresh.setAccessibilityIdentifier("subscription-models-refresh")
        fetch()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        if choices.search.isEnabled { view.window?.makeFirstResponder(choices.search) }
    }

    // Only one CLI read at a time. More checkmarks join the next batch.
    // Search and deselection stay live, and a reply never changes the selection.
    private func resolveSelection() {
        selectionChanged?()
        let ids = unresolved
        guard !reading, !resolving, !ids.isEmpty, case .acp(let backend) = source else { return }
        resolving = true
        refresh.isEnabled = false
        read(.acpSelection(backend: backend, modelIds: ids)) { [weak self] result in
            guard let self else { return }
            resolving = false
            refresh.isEnabled = !isSaving
            switch result {
            case .success(let models):
                for model in models { entries[model.id] = model }
            case .failure(let error):
                if !Set(ids).isDisjoint(with: choices.selected) {
                    detailFailure = AppProblem.failure(error, source: L10n.text("读取订阅模型")).localizedDetail
                    refresh.title = L10n.text("重试")
                    selectionChanged?()
                    return
                }
            }
            resolveSelection()
        }
    }

    private var selection: [String] = []
    private func fetch() {
        guard !reading, !resolving, !isSaving else { return }
        if detailFailure != nil {
            detailFailure = nil
            refresh.title = L10n.text("刷新")
            resolveSelection()
            return
        }
        if !entries.isEmpty { selection = choices.selected }
        reading = true
        entries.removeAll()
        refresh.isEnabled = false
        choices.apply([], selection: [], emptyMessage: L10n.text("正在读取订阅模型…"))
        selectionChanged?()
        read(source) { [weak self] result in
            guard let self else { return }
            reading = false
            refresh.isEnabled = true
            switch result {
            case .failure(let error):
                refresh.title = L10n.text("重试")
                let problem = AppProblem.failure(error, source: L10n.text("读取订阅模型"))
                choices.apply([], selection: [], emptyMessage: problem.localizedDetail)
            case .success(let models):
                refresh.title = L10n.text("刷新")
                let items = models.map { model in
                    self.entries[model.id] = model
                    return ModelChecklist.Item(key: model.id, title: model.label, modelID: model.id, included: self.existing.contains(model.id))
                }
                choices.apply(items.isEmpty ? [] : [.init(title: "", items: items)],
                              selection: selection, emptyMessage: L10n.text("账户未提供可选模型。"))
                if choices.search.isEnabled { view.window?.makeFirstResponder(choices.search) }
            }
            lastSelection = choices.selected
            resolveSelection()
        }
    }
}

extension ProviderEditorController {
    var catalogSource: SubscriptionModelSource? {
        guard usesSubscription else { return nil }
        if composition.usesACPSubscription { return .acp(backend: normalizedBackend) }
        guard let providerID else { return nil }
        return .saved(gatewayId: editGateway ?? store.gateway.id, providerId: providerID)
    }

    func chooseSubscriptionModels() {
        guard creation?.isSaving != true, let source = catalogSource else { return }
        if case .saved = source, let provider,
           clearAuthentication || linkedLoginChanged || normalizedBackend != provider.executionBackend ||
           endpoint != provider.endpoint || (editingAPIKey && apiKey != originalAPIKey) ||
           codexClientVersion != (provider.codexClientVersion ?? "") {
            let alert = NSAlert()
            alert.messageText = L10n.text("请先保存连接更改，再读取订阅模型。")
            if let window = view.window { alert.beginSheetModal(for: window) }
            return
        }
        guard validCLI else {
            selection = .connection
            rebuildList()
            renderDetail()
            view.window?.makeFirstResponder(executableField)
            return
        }
        SettingsControls.sheet(in: view.window, size: NSSize(width: 530, height: 460)) { [weak self] dismiss in
            guard let self else { return NSViewController() }
            let controller = NSViewController()
            let catalog = SubscriptionModelsController(store: store, source: source,
                                                        existing: Set(models.map(\.providerModelID)))
            controller.addChild(catalog)
            let summary = ProviderSettingsLayout.caption("")
            let add = ToolButton(L10n.text("添加到模型草稿"), key: "\r") { [weak self, weak catalog] in
                guard let self, let catalog, catalog.canAdd, catalogSource == catalog.source else { return }
                addModels(catalog.drafts)
                dismiss()
            }
            catalog.selectionChanged = { [weak catalog, weak add, weak summary] in
                add?.isEnabled = catalog?.canAdd == true
                summary?.stringValue = catalog?.summary ?? ""
            }
            let actions = ProviderSettingsLayout.actions(add, cancel: dismiss)
            actions.insertArrangedSubview(summary, at: 0)
            controller.view = ProviderSettingsLayout.page(catalog.view, header: ToolUI.heading(L10n.text("订阅模型")), footer: actions)
            return controller
        }
    }
}
