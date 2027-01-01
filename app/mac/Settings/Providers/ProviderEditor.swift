import AppKit
import VeluneBindings

enum ProviderEditorSelection: Hashable {
    case connection, quota, model(UUID)

    var key: String {
        switch self {
        case .connection: "connection"
        case .quota: "quota"
        case .model(let id): id.uuidString
        }
    }
}

@MainActor final class ProviderEditorController: NSViewController {
    let store: DeviceStore
    let provider: ProviderSummary?
    let template: ProviderTemplate?
    let editApplication: VeluneApplication?
    let editGateway: String?
    let close: () -> Void
    let creation: ProviderCreationFlow?
    var name = ""
    var protocolID: ApiProtocol = .chatCompletions
    var endpoint = ""
    var codexClientVersion = ""
    var models: [ProviderModelDraft] = []
    var reviewedRemovals: Set<RemovalImpact> = []
    var removalReview: RemovalReviewPanel? {
        didSet { removalReview?.didEnd = { [weak self] in self?.removalReview = nil } }
    }
    var budget = BudgetDraft()
    var quotaLimits: [QuotaLimit] = []
    var composition = ProviderComposition()
    var selection: ProviderEditorSelection = .connection
    var apiKey = ""
    var originalAPIKey: String?
    var attemptedKeyRead = false
    var apiKeyReadFailure: String?
    let apiKeyReadFeedback = ReloadFeedback()
    private lazy var apiKeyReadObservation = ToolObservation { [weak self] in
        guard let self, selection == .connection, apiKeyReadFeedback.phase == .idle else { return }
        renderDetail()
    }
    var saveFailure: String?
    var savesBeforeLogin = false
    let saveFeedback = ReloadFeedback()
    private lazy var saveObservation = ToolObservation { [weak self] in self?.updateSave() }
    var showKey = false
    var editingAPIKey = false
    var clearAuthentication = false
    var quotaAccessKeyID = ""
    var quotaSecret = ""
    var quotaConfirmed = false
    var clearingQuotaAuthentication = false
    var linkedLogin: LinkedClaudeLogin?
    var executableCandidates: [String] = []
    weak var executableField: ToolField?
    weak var executablePicker: ToolPicker?
    var savedID: String?
    var startingLogin = false

    let detail = NSView()
    private weak var modelWorkspace: NSView?
    private var frozenModelControls: [NSControl] = []
    private let list = ToolTable(label: L10n.text("提供商配置"), sidebar: true)
    private var displayed: ProviderEditorSelection?
    weak var firstField: NSTextField?
    var connectionExpanded = false
    private let validation = ProviderSettingsLayout.caption("")
    private var creationModelSelection: ProviderEditorSelection?
    private lazy var remove = ToolButton("") { [weak self] in
        guard let self, case .model(let id) = selection else { return }
        removeModel(id)
    }
    private var saveButton: ToolButton?
    private(set) var addition: SubscriptionModelsController?
    private weak var cancelAddition: ToolButton?
    var loginButton: ToolButton?
    var billingButton: ToolButton?
    private var templateButton: ToolButton?
    private var compactionButton: NSButton?
    private var quotaController: ProviderQuotaController?
    private var lastAuthentication: ProviderAuthenticationDescription?
    private lazy var observation = ToolObservation { [weak self] in self?.updateFromStore() }

    init(store: DeviceStore, provider: ProviderSummary?, template: ProviderTemplate? = nil, editApplication: VeluneApplication? = nil,
         editGateway: String? = nil, creation: ProviderCreationFlow? = nil, dismiss: @escaping () -> Void) {
        self.store = store
        self.provider = provider
        self.template = template
        self.editApplication = editApplication
        self.editGateway = editGateway
        self.creation = creation
        close = dismiss
        super.init(nibName: nil, bundle: nil)
        if let provider {
            name = provider.name
            protocolID = provider.protocol
            endpoint = provider.endpoint
            models = provider.models.map(ProviderModelDraft.init)
            budget = BudgetDraft(provider.budget)
            quotaLimits = provider.quotaLimits
            composition = provider.composition
            codexClientVersion = provider.codexClientVersion ?? ""
            linkedLogin = provider.authentication.linkedLogin
        } else if let template {
            name = template.kind == .subscription ? L10n.text(template.name) : ""
            protocolID = template.protocol
            endpoint = template.endpoint
            composition = template.composition
        }
        editingAPIKey = (!usesSubscription || usesAPIKey) && authentication.method == .unconfigured
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func prepareModelAddition(read: SubscriptionModelsController.Read? = nil) {
        guard let source = catalogSource else { addModel(ProviderModelDraft()); return }
        guard validCLI else { return }
        addition = SubscriptionModelsController(store: store, source: source,
                                                existing: Set(models.map(\.providerModelID)), read: read)
    }

    private func installAddition(_ catalog: SubscriptionModelsController) {
        addChild(catalog)
        let saved = models
        catalog.selectionChanged = { [weak self, weak catalog] in
            guard let self, let catalog else { return }
            models = saved + catalog.drafts
            saveFailure = nil
            updateSave()
        }
        let cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in self?.close() }
        let save = ToolButton(L10n.text("添加模型"), key: "\r") { [weak self] in self?.commit() }
        saveButton = save
        cancelAddition = cancel
        let header = ToolUI.heading(L10n.text("选择订阅模型"))
        let footer = ToolUI.row(validation, NSView(), cancel, save)
        view = ProviderSettingsLayout.page(catalog.view, header: header, footer: footer)
        saveObservation.watch(saveFeedback)
        observation.watch(store)
        updateSave()
    }

    override func loadView() {
        if let addition { installAddition(addition); return }
        let add = ToolButton("") { [weak self] in self?.addModel(ProviderModelDraft()) }
        add.setAccessibilityIdentifier("provider-add-model")
        add.setAccessibilityLabel(L10n.text("添加新模型"))
        add.toolTip = L10n.text("添加新模型")
        remove.setAccessibilityLabel(L10n.text("移除模型…"))
        let templates = ToolButton(catalogSource != nil ? L10n.text("订阅模型…") : L10n.text("模板…")) { [weak self] in
            guard let self else { return }
            if catalogSource != nil { chooseSubscriptionModels() }
            else { showTemplatePicker() }
        }
        templates.toolTip = catalogSource != nil ? L10n.text("从订阅添加模型") : L10n.text("从模板添加模型")
        templates.setAccessibilityLabel(templates.toolTip)
        let sidebar = SettingsControls.sidebar(list, add: add, remove: remove, trailing: templates)
        list.setAccessibilityIdentifier("provider-editor-list")
        list.allowsEmptySelection = false
        list.returnActivates = true
        list.selectionChanged = { [weak self] in self?.chooseRow(self?.list.selection.first) }
        list.activate = { [weak self] in self?.chooseRow($0, focus: true) }
        list.contextMenu = { [weak self] in self?.menu(for: $0) }
        let modelDetail = creation == nil ? detail : NSView()
        let split = ToolUI.split(left: sidebar, right: modelDetail, leftWidth: 188, leftMinimum: 188, rightMinimum: 365)
        modelWorkspace = split.view
        split.splitViewItems[0].preferredThicknessFraction = 0.28
        split.splitViewItems[0].maximumThickness = 205
        addChild(split)
        if let creation {
            view = creation.makeView(editor: self, models: split.view, modelDetail: modelDetail)
            lastAuthentication = authentication
            observation.watch(store)
            rebuildList()
            renderDetail()
            discoverExecutables()
            return
        }
        let save = ToolButton(L10n.text("保存")) { [weak self] in self?.commit() }
        saveButton = save
        let title = provider == nil ? L10n.text("添加 {value}", template.map { L10n.text($0.name) } ?? L10n.text("AI 提供商")) : L10n.text("编辑 AI 提供商")
        let actions = ProviderSettingsLayout.actions(save) { [weak self] in self?.close() }
        actions.insertArrangedSubview(validation, at: 0)
        saveObservation.watch(saveFeedback)
        apiKeyReadObservation.watch(apiKeyReadFeedback)
        view = ProviderSettingsLayout.editor(split.view, title: title, actions: actions)
        lastAuthentication = authentication
        observation.watch(store)
        rebuildList()
        renderDetail()
        if selection == .connection { readAPIKeyIfNeeded() }
        if let providerID { store.readProviderQuotas([providerID]) }
        discoverExecutables()
    }

    private func chooseRow(_ key: String?, focus: Bool = false) {
        guard creation?.isSaving != true, let key else { return }
        let next: ProviderEditorSelection
        if let id = UUID(uuidString: key) { next = .model(id) }
        else { next = key == ProviderEditorSelection.quota.key ? .quota : .connection }
        if next != selection {
            selection = next
            if list.selection.first != key { rebuildList() }
            renderDetail()
            if selection == .connection { readAPIKeyIfNeeded() }
        }
        if focus, let firstField { view.window?.makeFirstResponder(firstField) }
    }

    private func menu(for key: String?) -> NSMenu? {
        guard creation?.isSaving != true, let key, key != "models" else { return nil }
        let menu = NSMenu()
        menu.addItem(ClosureMenuItem(L10n.text("编辑")) { [weak self] in self?.chooseRow(key, focus: true) })
        if let id = UUID(uuidString: key) {
            menu.addItem(ClosureMenuItem(L10n.text("复制为变体")) { [weak self] in self?.duplicateModel(id) })
            menu.addItem(ClosureMenuItem(L10n.text("移除模型…")) { [weak self] in self?.removeModel(id) })
        }
        return menu
    }

    func rebuildList() {
        var rows: [ToolTable.Row] = []
        if creation == nil { rows.append(.init(id: ProviderEditorSelection.connection.key, title: L10n.text("连接与认证"), symbol: "network")) }
        if creation == nil && showsQuota {
            rows.append(.init(id: ProviderEditorSelection.quota.key, title: L10n.text("额度与使用上限"), symbol: "gauge.with.dots.needle.50percent"))
        }
        rows.append(.init(id: "models", title: L10n.text("模型（{value}）", models.count), group: true))
        for model in models {
            let subtitle = model.displayName != model.providerModelID ? model.providerModelID : nil
            rows.append(.init(id: model.id.uuidString, title: model.displayName, detail: subtitle,
                              symbol: model.valid ? nil : "exclamationmark.triangle"))
        }
        if !rows.contains(where: { $0.id == selection.key }) { selection = .connection }
        let changed = list.selection.first != selection.key
        list.apply(rows, selection: rows.contains { $0.id == selection.key } ? [selection.key] : [])
        if changed, list.selectedRow >= 0 { list.scrollRowToVisible(list.selectedRow) }
    }

    var selectedCompactionTarget: ModelAutoCompactionTarget? {
        modelIndex.flatMap { modelAutoCompactionTarget(models[$0]) }
    }

    func selectCreationPage(models showModels: Bool) {
        if showModels { selection = creationModelSelection ?? models.first.map { .model($0.id) } ?? .connection }
        else { creationModelSelection = selection; selection = .connection }
        rebuildList()
        renderDetail()
        if let firstField { view.window?.makeFirstResponder(firstField) }
    }

    func renderDetail() {
        ToolUI.availability(remove, blocked: modelIndex == nil ? L10n.text("请选择要移除的模型。") : nil, help: L10n.text("移除模型…"))
        if selection != .connection { showKey = false }
        let sameSelection = selection == displayed
        displayed = selection
        firstField = nil
        quotaController?.removeFromParent()
        quotaController = nil
        loginButton = nil
        billingButton = nil
        templateButton = nil
        compactionButton = nil
        if selection == .quota, showsQuota {
            let child = ProviderQuotaController(store: store, providerID: providerID, limits: quotaLimits, subscriptionTarget: subscriptionTarget) { [weak self] limits in
                self?.quotaLimits = limits
                self?.updateSave()
            }
            quotaController = child
            addChild(child)
            detail.subviews.forEach { $0.removeFromSuperview() }
            ToolUI.pin(child.view, in: detail)
        } else {
            let form: SettingsFormView
            if let index = modelIndex { form = modelForm(index) }
            else if creation?.showsModels == true {
                form = SettingsFormView(grouped: true)
                form.section(L10n.text("配置模型"))
                form.note(usesSubscription ? L10n.text("也可以先创建提供商，完成认证后从订阅添加模型。") : L10n.text("添加模型 ID，或从已保存的模板和公开目录中选择。"))
                form.add(ToolButton(L10n.text("添加新模型")) { [weak self] in self?.addModel(ProviderModelDraft()) })
                form.add(ToolButton(L10n.text("从模板添加模型")) { [weak self] in self?.showTemplatePicker() })
            } else { form = connectionForm() }
            ProviderSettingsLayout.replace(detail, with: form, preservingScroll: sameSelection)
        }
        updateSave()
    }

    private func modelForm(_ index: Int) -> SettingsFormView {
        let draft = models[index]
        let form = SettingsFormView(grouped: true)
        firstField = appendProviderModelFields(to: form, draft: draft, showsParameters: !composition.usesACPSubscription,
            read: { [weak self] in self?.models.first { $0.id == draft.id } ?? draft },
            update: { [weak self] value in
                guard let self, creation?.isSaving != true,
                      let index = models.firstIndex(where: { $0.id == value.id }) else { return }
                let old = models[index].providerModelID
                if old != value.providerModelID, budget.prices[value.providerModelID] == nil,
                   let price = budget.prices[old], !models.contains(where: { $0.id != value.id && $0.providerModelID == old }) {
                    budget.prices[value.providerModelID] = price
                    budget.prices[old] = nil
                }
                models[index] = value
                rebuildList()
                updateSave()
            })
        appendPrice(to: form, model: draft)
        let advanced = SettingsFormView()
        compactionButton = RuntimeAutoCompactionController.addAction(to: advanced, store: store,
            target: selectedCompactionTarget, presenter: self)
        form.group()
        form.disclosure(L10n.text("自动压缩"), content: advanced, summary: selectedCompactionTarget == nil ? L10n.text("保存后可设置") : L10n.text("按代理设置"))
        let template = ToolButton(L10n.text("保存为模型模板…")) { [weak self] in self?.saveTemplate(for: draft.id) }
        templateButton = template
        form.group()
        form.add(ToolUI.row(template, ToolButton(L10n.text("复制为变体")) { [weak self] in self?.duplicateModel(draft.id) }, NSView()))
        return form
    }

    private func duplicateModel(_ id: UUID) {
        guard var source = models.first(where: { $0.id == id }) else { return }
        source.id = UUID()
        source.recordKey = ""
        addModel(source)
    }

    private func removeModel(_ id: UUID) {
        guard creation?.isSaving != true, let window = view.window, let model = models.first(where: { $0.id == id }) else { return }
        let keys = removedKeys(excluding: id)
        let key = model.recordKey
        let detail = key.isEmpty ? L10n.text("保存提供商后生效。") : L10n.text("保存提供商后生效。使用此模型的会话可能需要重选模型。")
        removalReview = .routes(in: window, title: L10n.text("移除「{value}」？", model.displayName),
            detail: detail,
            action: L10n.text("移除"), store: store, providerID: providerID, application: editApplication, impacts: { [store] in
                store.routeImpacts(removing: keys).filter { $0.removed.contains(key) }
            }) { [weak self] impacts in
            guard let self, creation?.isSaving != true else { return }
            reviewedRemovals.formUnion(impacts)
            models.removeAll { $0.id == id }
            if selection == .model(id) {
                selection = .connection
                renderDetail()
                readAPIKeyIfNeeded()
            }
            rebuildList()
            updateSave()
        }
    }

    private func showTemplatePicker() {
        guard creation?.isSaving != true else { return }
        SettingsControls.sheet(in: view.window, size: ModelTemplatePickerController.draftSize) { dismiss in
            ModelTemplatePickerController(store: self.store, mode: .draft { [weak self] values in
                self?.addModels(values.map { ProviderModelDraft($0.model) })
            }, dismiss: dismiss)
        }
    }

    private func saveTemplate(for id: UUID) {
        guard creation?.isSaving != true, let draft = models.first(where: { $0.id == id }), draft.valid else { return }
        let model = draft.definition
        let template = ModelTemplate(id: "", name: model.displayName, suggestedProviderModelId: model.providerModelId,
            nickname: model.nickname, icon: model.icon, contextWindow: model.contextWindow, maxOutputTokens: model.maxOutputTokens,
            reasoningLevels: model.reasoningLevels)
        SettingsControls.sheet(in: view.window, size: NSSize(width: 500, height: 460)) { dismiss in
            ModelTemplateEditorController(store: self.store, template: template, dismiss: dismiss)
        }
    }

    func addModel(_ draft: ProviderModelDraft) { addModels([draft]) }

    func addModels(_ drafts: [ProviderModelDraft]) {
        guard creation?.isSaving != true, let last = drafts.last else { return }
        models.append(contentsOf: drafts)
        selection = .model(last.id)
        guard isViewLoaded else { return }
        rebuildList()
        renderDetail()
        if let firstField { view.window?.makeFirstResponder(firstField) }
    }

    func freezeCreationForm(_ frozen: Bool) {
        if frozen, let modelWorkspace {
            func controls(_ view: NSView) -> [NSControl] {
                let editable = (view as? NSTextField)?.isEditable ?? true
                let control = (view as? NSControl).flatMap { $0.isEnabled && editable ? $0 : nil }
                return (control.map { [$0] } ?? []) + view.subviews.flatMap(controls)
            }
            frozenModelControls = controls(modelWorkspace)
            frozenModelControls.forEach { $0.isEnabled = false }
        } else {
            frozenModelControls.forEach { $0.isEnabled = true }
            frozenModelControls.removeAll()
        }
    }

    func updateSave() {
        creation?.update()
        let reason = saveUnavailableReason
        if let addition {
            addition.isSaving = saveFeedback.phase == .reading
            cancelAddition?.isEnabled = !addition.isSaving
        }
        let message = saveFailure ?? (addition?.canAdd == false ? addition?.summary : reason ?? addition?.summary)
        validation.stringValue = message ?? ""
        validation.toolTip = message
        validation.isHidden = validation.stringValue.isEmpty
        if let saveButton {
            saveButton.showFeedback(savesBeforeLogin ? .idle : saveFeedback.phase)
            ProviderSettingsLayout.disabled(saveButton, when: reason)
        }
        if let loginButton {
            loginButton.showFeedback(savesBeforeLogin ? saveFeedback.phase : .idle)
            ProviderSettingsLayout.disabled(loginButton, when: awaitsFirstSave ? reason : configurationBusyReason)
        }
        if let billingButton {
            billingButton.isHidden = providerBillingService(endpoint: endpoint) == nil
            ToolUI.availability(billingButton, blocked: providerID == nil || quotaAuthentication?.endpoint != endpoint ? L10n.text("请先保存连接配置。") : nil,
                                help: L10n.text("使用独立的组织查询凭据查看用量和账单。"))
        }
        guard creation?.isSaving != true else { return }
        if let templateButton { ProviderSettingsLayout.disabled(templateButton, when: modelIndex.map { models[$0].valid } == true ? nil : L10n.text("请填写有效的模型配置。")) }
        if let compactionButton, selectedCompactionTarget != nil {
            ProviderSettingsLayout.disabled(compactionButton, when: !store.hasModelAutoCompactionWriter ? L10n.text("当前设备不可写。") : store.isPerforming(.autoCompaction) ? L10n.text("正在读取配置。") : nil)
        }
    }

    func beginLogin(_ id: String) {
        startingLogin = true
        store.startAuthentication(id)
    }

    private func updateFromStore() {
        if addition != nil { updateSave(); return }
        if startingLogin {
            if store.authentication.showsAuthentication, let window = view.window, window.attachedSheet == nil {
                startingLogin = false
                SettingsControls.sheet(in: window, size: NSSize(width: 560, height: 430)) { dismiss in
                    ProviderAuthenticationController(store: self.store, dismiss: dismiss)
                }
            } else if !store.isSubmittingProviderLogin { startingLogin = false }
        }
        if selection == .connection, lastAuthentication != authentication {
            lastAuthentication = authentication
            renderDetail()
        }
        if creation == nil, list.rows.contains(where: { $0.id == ProviderEditorSelection.quota.key }) != showsQuota {
            let previous = selection
            rebuildList()
            if previous != selection { renderDetail() }
        }
        updateSave()
    }
}
