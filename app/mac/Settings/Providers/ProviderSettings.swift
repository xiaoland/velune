import AppKit
import VeluneBindings

@MainActor final class ProviderSettingsController: NSViewController {
    private let store: DeviceStore
    private let list = ToolTable(label: L10n.text("AI 提供商"), sidebar: true)
    private let detail = NSView()
    private var providers: [ProviderSummary] = []
    private var displayed: ProviderSummary?
    private var quotas: [String: QuotaObservation] = [:]
    private var displayedQuota: QuotaObservation?
    private var providerGatewayID: String?
    private var usageDisplay: UsageDisplay?
    private var quotaIDs: [String] = []
    private var quotaGatewayID: String?
    private var quotaRead: Task<Void, Never>?
    private(set) var removalReview: RemovalReviewPanel? {
        didSet { removalReview?.didEnd = { [weak self] in self?.removalReview = nil } }
    }
#if VELUNE_DEV_CHECKS
    var presentHistoryForCheck: ((String, QuotaMetric?) -> Void)?
#endif
    private lazy var observation = ToolObservation { [weak self] in self?.update() }
    private lazy var importButton = ToolButton(L10n.text("导入…")) { [weak self] in
        guard let self else { return }
        SettingsControls.sheet(self, ProviderImportController(store: store), title: L10n.text("导入提供商"))
    }
    private lazy var remove = ToolButton("") { [weak self] in
        if let self, let selected { deleteProvider(selected) }
    }

    init(store: DeviceStore) {
        self.store = store
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    deinit { quotaRead?.cancel() }

    override func loadView() {
        let add = ToolButton("") { [weak self] in self?.create() }
        add.setAccessibilityLabel(L10n.text("添加 AI 提供商"))
        add.toolTip = L10n.text("添加 AI 提供商")
        remove.setAccessibilityLabel(L10n.text("删除所选提供商"))
        list.selectionChanged = { [weak self] in self?.showDetail() }
        list.returnActivates = true
        list.activate = { [weak self] id in
            guard let self, let provider = providers.first(where: { $0.id == id }) else { return }
            edit(provider)
        }
        list.contextMenu = { [weak self] id in
            guard let provider = self?.providers.first(where: { $0.id == id }) else { return nil }
            let menu = NSMenu()
            menu.addItem(ClosureMenuItem(L10n.text("编辑…")) { [weak self] in self?.edit(provider) })
            menu.addItem(ClosureMenuItem(provider.enabled ? L10n.text("停用") : L10n.text("启用")) { [weak self] in
                self?.store.setProviderEnabled(provider, !provider.enabled)
            })
            menu.addItem(ClosureMenuItem(L10n.text("删除…")) { [weak self] in self?.deleteProvider(provider) })
            return menu
        }
        importButton.setAccessibilityLabel(L10n.text("从代理导入提供商"))
        let sidebar = SettingsControls.sidebar(list, add: add, remove: remove, trailing: importButton)
        let split = ToolUI.split(left: sidebar, right: detail, leftWidth: 242, leftMinimum: 236, rightMinimum: 310)
        addChild(split)
        view = split.view
        observation.watch(store)
        update()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        update()
    }

    private var selected: ProviderSummary? {
        let row = list.selectedRow
        return providers.indices.contains(row) ? providers[row] : nil
    }

    private var quotaFailures: [String: String] = [:]

    private func update() {
        ToolUI.availability(importButton, blocked: store.providerImportTypes.isEmpty ? L10n.text("当前执行设备不支持从代理导入提供商。") : nil,
                            help: L10n.text("从代理导入提供商与模型"))
        let nextQuotas = store.providerQuotas
        let failures = store.quotaStore.refreshFailures
        let failuresChanged = failures != quotaFailures
        quotaFailures = failures
        let displayChanged = usageDisplay != store.usageDisplay
        guard providers != store.providers || quotas != nextQuotas || displayChanged || failuresChanged
            || providerGatewayID != store.gateway.id || detail.subviews.isEmpty else { return }
        providerGatewayID = store.gateway.id
        quotas = nextQuotas
        usageDisplay = store.usageDisplay
        let previous = Set(providers.map(\.id))
        let current = selected?.id
        providers = store.providers
        let next = providers.first { !previous.contains($0.id) } ?? providers.first { $0.id == current } ?? providers.first
        let rows = providers.map { provider in
            let auth = provider.authentication
            let source: String?
            if let target = executionTarget(provider) {
                source = target
            } else if let subscription = provider.composition.subscriptionName {
                source = auth.accountLabel.map { "\(subscription) …\($0)" } ?? subscription
            } else {
                source = URL(string: provider.endpoint)?.host
            }
            let status = !provider.enabled ? L10n.text("已停用") : auth.awaitsSignIn ? L10n.text("需要登录") : !auth.configured ? L10n.text("需要认证") :
                quotaSummary(provider) ?? L10n.text("{value} 个模型", provider.models.count)
            return ToolTable.Row(id: provider.id, title: provider.name, detail: source, trailing: status,
                                 muted: !provider.enabled, help: !provider.enabled ? L10n.text("此提供商已停用。") : nil)
        }
        list.apply(rows, selection: next.map { [$0.id] } ?? [])
        if next?.id != current, list.selectedRow >= 0 { list.scrollRowToVisible(list.selectedRow) }
        showDetail(force: displayChanged || failuresChanged)
        readQuotas()
    }

    private func readQuotas() {
        let ids = providers.filter { $0.authentication.configured && $0.composition.quotaSource != .none }.map(\.id)
        guard ids != quotaIDs || quotaGatewayID != store.gateway.id else { return }
        quotaIDs = ids
        quotaGatewayID = store.gateway.id
        quotaRead?.cancel()
        guard !ids.isEmpty, !store.isPreview else { return }
        let store = self.store
        quotaRead = Task { @MainActor in
            let changes = store.dataChanges([.providerQuota])
            store.readProviderQuotas(ids)
            for await _ in changes {
                guard !Task.isCancelled else { return }
                store.readProviderQuotas(ids)
            }
        }
    }

    private func quotaSummary(_ provider: ProviderSummary) -> String? {
        guard let quota = quotas[provider.id] else { return nil }
        guard quota.freshness == .fresh else {
            return quota.freshness == .unsupported ? nil : QuotaStatusText.summary(quota)
        }
        let group = QuotaPresentation.project(quota.windows, limits: provider.quotaLimits, freshness: .fresh, display: store.usageDisplay)
        guard let tightest = group.tightest else {
            return quota.balances.first?.formatted ?? (quota.windows.isEmpty ? nil : L10n.text("观测已过期"))
        }
        let window = group.windows[Int(tightest)]
        let amount = L10n.text(window.value)
        return window.status.map { L10n.text("{0}，{1}", amount, L10n.text($0)) } ?? amount
    }

    func reveal(device: DeviceStore, id: String, metric: QuotaMetric?) {
        guard store === device else { return }
        loadViewIfNeeded()
        guard let row = providers.firstIndex(where: { $0.id == id }) else { return }
        list.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        list.scrollRowToVisible(row)
        showDetail()
        if let metric { openHistory(id: id, metric: metric) }
    }

    private func openHistory(id: String, metric: QuotaMetric? = nil) {
        guard view.window?.attachedSheet == nil else { return }
#if VELUNE_DEV_CHECKS
        if let presentHistoryForCheck { presentHistoryForCheck(id, metric); return }
#endif
        SettingsControls.sheet(in: view.window, size: NSSize(width: 650, height: 560)) { dismiss in
            QuotaHistoryController(store: self.store, providerID: id, metric: metric, dismiss: dismiss)
        }
    }

    private func executionTarget(_ provider: ProviderSummary) -> String? {
        guard provider.composition.usesACPSubscription else { return nil }
        let destination = provider.composition.cliSSHDestination
        return destination.map { "SSH \($0)" } ?? (store.transport?.isRemote == true ? L10n.text("提供商所在设备") : L10n.text("本机"))
    }

    private func showDetail(force: Bool = false) {
        let quota = selected.flatMap { quotas[$0.id] }
        guard force || displayed != selected || displayedQuota != quota || detail.subviews.isEmpty else { return }
        displayedQuota = quota
        let sameProvider = displayed?.id == selected?.id
        displayed = selected
        let form = SettingsFormView(grouped: true)
        let templates = ToolButton(L10n.text("模型模板…")) { [weak self] in self?.showTemplates() }
        if let provider = selected {
            let toggle = SettingsSwitch(L10n.text("启用此提供商"), value: provider.enabled) { [weak self] enabled in
                self?.store.setProviderEnabled(provider, enabled)
            }
            toggle.setAccessibilityIdentifier("settings-provider-enabled")
            form.section(provider.name, trailing: toggle).toolTip = provider.name
            let auth = provider.authentication
            let status = switch auth.method {
            case .apiKey: auth.configured ? L10n.text("已配置 API key") : L10n.text("需要配置 API key")
            case .oAuth where provider.authenticationSource == .devinCli: L10n.text("登录由 Devin CLI 管理")
            case .oAuth: auth.configured ? L10n.text("已登录 OAuth 账户") : L10n.text("需要登录 OAuth 账户")
            case .unconfigured: L10n.text("尚未配置")
            }
            form.add(SettingsLink(L10n.text("连接与认证"), value: status) { [weak self] in
                self?.edit(provider)
            })
            if let label = auth.accountLabel { form.readOnlyValue(L10n.text("账户"), "…\(label)") }
            if auth.configured && provider.composition.quotaSource != .none { appendQuota(provider, to: form) }
            if let name = provider.composition.subscriptionName { form.readOnlyValue(L10n.text("订阅"), name) }
            if !provider.composition.usesACPSubscription, let descriptor = store.protocols.first(where: { $0.id == provider.protocol }) {
                form.readOnlyValue(L10n.text("协议"), descriptor.name)
            }
            if !provider.endpoint.isEmpty {
                form.readOnlyValue(L10n.text("服务地址"), provider.endpoint)
            }
            if let target = executionTarget(provider) { form.readOnlyValue(L10n.text("执行目标"), target) }
            let title = provider.composition.subscriptionTemplate != nil ? L10n.text("从订阅添加…") : L10n.text("添加模型…")
            let add = ToolButton(title) { [weak self] in self?.edit(provider, destination: .newModel) }
            templates.controlSize = .small
            add.controlSize = .small
            form.section(L10n.text("模型（{value}）", provider.models.count), trailing: ToolUI.row(templates, add))
            if provider.models.isEmpty { form.note(L10n.text("尚未添加模型")) }
            let names = Dictionary(grouping: provider.models, by: { $0.displayName.lowercased() })
            for model in provider.models {
                let duplicate = names[model.displayName.lowercased(), default: []].count > 1
                let identifier = model.displayName == model.providerModelId ? nil : model.providerModelId
                let link = ProviderSettingsLayout.modelLink(model.displayName,
                    subtitle: duplicate ? identifier : nil,
                    metric: model.contextWindow.map { L10n.text("上下文 {value}", TokenCount.format($0)) },
                    action: L10n.text("编辑模型「{value}」", model.displayName), extra: duplicate ? nil : identifier) { [weak self] in
                        self?.edit(provider, destination: .model(model.recordKey))
                    }
                form.add(link)
            }
        } else {
            form.section(L10n.text("AI 提供商"), trailing: templates)
            form.note(providers.isEmpty ? L10n.text("添加 AI 提供商以配置模型和认证。") : L10n.text("选择提供商以查看连接、认证和模型。"))
        }
        ToolUI.availability(remove, blocked: selected == nil ? L10n.text("请选择提供商。") : nil, help: L10n.text("删除所选提供商"))
        ProviderSettingsLayout.replace(detail, with: form, preservingScroll: sameProvider)
    }

    private func appendQuota(_ provider: ProviderSummary, to form: SettingsFormView) {
        let quota = quotas[provider.id]
        let history = ToolButton(L10n.text("历史…")) { [weak self] in self?.openHistory(id: provider.id) }
        let refresh = store.quotaStore.refreshButton(L10n.text("刷新"), providers: [provider.id])
        ProviderSettingsLayout.disabled(refresh, when: store.quotaStore.isRefreshing(provider.id) ? L10n.text("正在读取额度。") : nil)
        let heading = form.section(L10n.text("额度"), trailing: ToolUI.row(history, refresh))
        heading.toolTip = QuotaStatusText.detail(quota)
        if let failure = quotaFailures[provider.id] { form.note(failure) }
        guard let quota else { form.note(L10n.text("当前执行目标暂无额度数据。")); return }
        if let status = QuotaStatusText.inline(quota) { form.note(status) }
        QuotaPresentation.group(windows: quota.windows, limits: provider.quotaLimits, freshness: quota.freshness,
                                display: store.usageDisplay, showsModels: true, in: form)
        for balance in quota.balances {
            QuotaPresentation.balance(balance, fresh: quota.freshness == .fresh, in: form)
        }
    }

    private func create() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 685, height: 530)) { dismiss in
            ProviderCreationController(store: self.store, dismiss: dismiss, showProvider: { [weak self] id in
                guard let self else { return }
                reveal(device: store, id: id, metric: nil)
            })
        }
    }

    private func edit(_ provider: ProviderSummary, destination: ProviderEditorSessionController.Destination = .connection) {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 685, height: 550)) { dismiss in
            ProviderEditorSessionController(store: self.store, provider: provider, destination: destination, dismiss: dismiss)
        }
    }

    private func deleteProvider(_ provider: ProviderSummary) {
        guard let window = view.window else { return }
        let id = provider.id
        removalReview = .routes(in: window, title: L10n.text("删除提供商「{value}」？", provider.name),
            detail: L10n.text("同时删除其模型配置。使用这些模型的代理需要重选模型，原文件和会话保留。"),
            action: L10n.text("删除"), store: store, providerID: id, impacts: { [store] in
                guard let current = store.providers.first(where: { $0.id == id }) else { return [] }
                return store.routeImpacts(removing: Set(current.models.map(\.recordKey)))
            }) { [weak self] _ in
                self?.store.deleteProvider(id: id)
            }
    }

    private func showTemplates() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 620, height: 470)) { dismiss in
            ModelTemplatesController(store: self.store, dismiss: dismiss)
        }
    }
}
