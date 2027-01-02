import AppKit
import VeluneBindings

/// A provider model as a route lists it.
struct RouteMember: Identifiable {
    let provider: ProviderSummary
    let model: ProviderModel
    var id: String { model.recordKey }
    var title: String { L10n.text("{0}（{1}）", model.displayName, provider.name) }

    static func share(_ weight: UInt32, total: Double) -> String {
        let percentage = Double(weight) / total * 100
        if percentage < 1 { return "<1%" }
        if percentage > 99 && percentage < 100 { return ">99%" }
        return String(Int(percentage.rounded())) + "%"
    }
}

extension DeviceStore {
    func childRoute(_ key: String) -> ModelRoute? { gateway.routes.first { $0.recordKey == key } }
    func expandedMembers(_ members: [String]) -> [String] {
        members.flatMap { key in childRoute(key).map { expandedMembers($0.members) } ?? [key] }
    }

    func routeMember(_ recordKey: String) -> RouteMember? {
        for provider in providers { if let model = provider.models.first(where: { $0.recordKey == recordKey }) { return RouteMember(provider: provider, model: model) } }
        return nil
    }
    /// The subscription terms that apply to the route's members, once each.
    func disclosures(of members: [String]) -> [SubscriptionDisclosure] {
        var values: [SubscriptionDisclosure] = []
        for key in expandedMembers(members) { if let value = routeMember(key)?.provider.authentication.disclosure, !values.contains(value) { values.append(value) } }
        return values
    }
}

func stickyExplanation(_ strategy: RoutingStrategy) -> String {
    switch strategy {
    case .rotate, .weight: return L10n.text("会话保持时，每个新会话分到一个模型，之后继续使用它，直到它不再可用。")
    case .smart, .order: return L10n.text("会话保持时，会话继续使用上次成功应答的模型，直到它不再可用。")
    }
}

@MainActor final class ModelRoutesController: NSViewController {
    private let store: DeviceStore
    private let openProviders: (() -> Void)?
    private let list = ToolTable(label: L10n.text("模型路由"))
    private let empty = ToolUI.label(L10n.text("尚无模型路由"), secondary: true)
    private let detail = NSView()
    private var routes: [ModelRoute] = []
    private var quotaIDs: [String] = []
    private var quotaRead: Task<Void, Never>?
    private var visible = false
    private var signature: RouteOverviewState?
    private weak var policyDisclosure: DisclosureSectionView?
    private weak var quotaDisclosure: DisclosureSectionView?
    private weak var termsDisclosure: DisclosureSectionView?
    private var preview: NSPopover?
    private lazy var simulate = ToolButton(L10n.text("试算…")) { [weak self] in self?.simulateSelection() }
    private var removalReview: RemovalReviewPanel?
    private var startingLogin = false
    private lazy var observation = ToolObservation { [weak self] in self?.update() }
    private lazy var add = ToolButton("") { [weak self] in
        self?.edit(ModelRoute(recordKey: "", name: "", members: [], strategy: .smart, weights: [:], sticky: nil, enabled: true))
    }
    private lazy var remove = ToolButton("") { [weak self] in
        if let self, let selected { deleteRoute(selected) }
    }

    init(store: DeviceStore, openProviders: (() -> Void)? = nil) {
        self.store = store
        self.openProviders = openProviders
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        add.setAccessibilityLabel(L10n.text("添加模型路由"))
        remove.setAccessibilityLabel(L10n.text("删除所选路由"))
        list.allowsEmptySelection = false
        list.selectionChanged = { [weak self] in self?.showDetail() }
        list.returnActivates = true
        list.activate = { [weak self] id in
            guard let self, let route = routes.first(where: { $0.recordKey == id }) else { return }
            edit(route)
        }
        list.contextMenu = { [weak self] id in
            guard let route = self?.routes.first(where: { $0.recordKey == id }) else { return nil }
            let menu = NSMenu.workspace()
            menu.command(L10n.text("编辑…")) { [weak self] in self?.edit(route) }
            menu.command(route.enabled ? L10n.text("停用") : L10n.text("启用")) { [weak self] in
                self?.store.setModelRouteEnabled(route, !route.enabled)
            }
            menu.command(L10n.text("删除…")) { [weak self] in self?.deleteRoute(route) }
            return menu
        }
        let scroll = list.scrollHost()
        scroll.borderType = .bezelBorder
        let host = NSView()
        ToolUI.pin(scroll, in: host)
        ToolUI.center(empty, in: host)
        let sidebar = ProviderSettingsLayout.page(host, footer: ToolUI.row(SettingsControls.listActions(add: add, remove: remove), NSView()), padding: 12)
        let split = ToolUI.split(left: sidebar, right: detail, leftWidth: 192, leftMinimum: 172, rightMinimum: 350)
        addChild(split)
        view = split.view
        observation.watch(store)
        update()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        visible = true
        update()
        if quotaRead == nil { readQuotas(quotaIDs) }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        visible = false
        quotaRead?.cancel()
        quotaRead = nil
    }

    private var selected: ModelRoute? {
        let row = list.selectedRow
        return routes.indices.contains(row) ? routes[row] : nil
    }

    private func update() {
        let updated = store.gateway.routes
        if routes != updated {
            let old = Set(routes.map(\.recordKey))
            let current = selected?.recordKey
            routes = updated
            let next = routes.first { !old.contains($0.recordKey) } ?? routes.first { $0.recordKey == current } ?? routes.first
            let rows = routes.map { route in
                let count = route.members.count == 1 ? L10n.text("1 个模型") : L10n.text("{value} 个模型", route.members.count)
                return ToolTable.Row(id: route.recordKey, title: route.name, detail: route.strategy.label,
                    trailing: route.enabled ? count : L10n.text("已停用"), muted: !route.enabled,
                    help: route.enabled ? nil : L10n.text("此模型路由已停用。"))
            }
            list.apply(rows, selection: next.map { [$0.recordKey] } ?? [])
            if next?.recordKey != current, list.selectedRow >= 0 { list.scrollRowToVisible(list.selectedRow) }
            empty.isHidden = !routes.isEmpty
        }
        ToolUI.availability(add, blocked: store.providers.allSatisfy { $0.models.isEmpty } ? L10n.text("请先配置提供商模型。") : nil,
                            help: L10n.text("添加模型路由"))
        if startingLogin {
            if store.authentication.showsAuthentication, let window = view.window, window.attachedSheet == nil {
                startingLogin = false
                SettingsControls.sheet(in: window, size: NSSize(width: 560, height: 430)) { dismiss in
                    ProviderAuthenticationController(store: self.store, dismiss: dismiss)
                }
            } else if !store.isUpdatingRoutes {
                startingLogin = false
            }
        }
        showDetail()
    }

    private func readQuotas(_ ids: [String]) {
        quotaRead?.cancel()
        quotaRead = nil
        guard visible, !ids.isEmpty else { return }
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

    var compactionTarget: ModelAutoCompactionTarget? {
        guard let selected else { return nil }
        return .managed(selected.recordKey, title: selected.name, in: store)
    }

    private func showDetail() {
        let route = selected
        let members = (route?.members ?? []).map { key in
            store.routeMember(key).map { RouteMemberStatus(store: store, member: $0, route: route) }
        }
        let providers = store.expandedMembers(route?.members ?? []).compactMap { store.routeMember($0)?.provider }
        let next = RouteOverviewState(route: route, providers: providers,
            quota: Dictionary(providers.compactMap { provider in store.providerQuotas[provider.id].map { (provider.id, $0) } },
                uniquingKeysWith: { first, _ in first }),
            quotaFailures: store.quotaStore.refreshFailures, usage: store.usageDisplay, busy: store.isUpdatingRoutes,
            canCreate: add.isEnabled, canCompact: store.hasModelAutoCompactionWriter && !store.isPerforming(.autoCompaction) && !store.isShuttingDown)
        guard next != signature else { return }
        let sameRoute = signature?.route?.recordKey == route?.recordKey
        if signature?.route != route { preview?.close() }
        signature = next
        let ids = providers.filter { !$0.authentication.awaitsSignIn && $0.composition.quotaSource != .none }.map(\.id)
        let unique = ids.enumerated().filter { !ids.prefix($0.offset).contains($0.element) }.map(\.element)
        if unique != quotaIDs { quotaIDs = unique; readQuotas(unique) }
        ToolUI.availability(remove, blocked: route == nil ? L10n.text("请选择模型路由。") : nil, help: L10n.text("删除所选路由"))
        guard let route else {
            detail.subviews.forEach { $0.removeFromSuperview() }
            let message = routes.isEmpty ? (add.isEnabled ? L10n.text("添加路由，按策略在多个模型间切换。") : L10n.text("请先配置提供商模型。"))
                : L10n.text("选择一个路由，查看模型与额度。")
            let label = SettingsControls.label(message, secondary: true)
            label.alignment = .center
            label.widthAnchor.constraint(lessThanOrEqualToConstant: 320).isActive = true
            let content = ToolUI.column([label])
            content.alignment = .centerX
            if routes.isEmpty && add.isEnabled {
                content.addArrangedSubview(ToolButton(L10n.text("新建模型路由…")) { [weak self] in self?.add.performClick(nil) })
            } else if routes.isEmpty, let openProviders {
                content.addArrangedSubview(ToolButton(L10n.text("打开 AI 提供商"), perform: openProviders))
            }
            ToolUI.center(content, in: detail)
            return
        }
        let form = SettingsFormView(grouped: true)
        let compaction = RuntimeAutoCompactionController.action(store: store, target: compactionTarget, presenter: self)
        let edit = ToolButton(L10n.text("编辑…")) { [weak self] in self?.edit(route) }
        let toggle = SettingsSwitch(L10n.text("启用此模型路由"), value: route.enabled) { [weak self] enabled in
            self?.store.setModelRouteEnabled(route, enabled)
        }
        toggle.setAccessibilityIdentifier("settings-route-enabled")
        form.section(route.name, trailing: ToolUI.row(toggle, compaction, edit))
        let modelID = SettingsControls.identifier(route.recordKey)
        modelID.textColor = .secondaryLabelColor
        modelID.alignment = .right
        form.row(L10n.text("模型 ID"), modelID, trailing: true)
        let policy = SettingsFormView()
        policy.row(L10n.text("策略"), ToolUI.label(route.policyLabel))
        policy.row(L10n.text("会话保持"), ToolUI.label(route.affinityLabel))
        policy.note(L10n.text("{0}{1}", route.policyExplanation, route.affinityHelp))
        policy.note(L10n.text("跳过需要登录、冷却中或已达上限的模型。遇到限流或连接故障时，允许重试的请求会切换模型。"))
        if providers.contains(where: { $0.composition.cliBinary != nil }) {
            policy.note(L10n.text("已交给 CLI 的请求不会自动改派。"))
        }
        policyDisclosure = form.disclosure(L10n.text("路由策略"), content: policy, expanded: sameRoute && policyDisclosure?.isExpanded == true,
                                           summary: route.policyLabel)
        var refresh: ToolButton?
        if unique.contains(where: { store.providerQuotas[$0].map { $0.freshness != .unsupported } ?? false }) {
            let button = store.quotaStore.refreshButton(L10n.text("刷新额度"), providers: unique)
            ProviderSettingsLayout.disabled(button, when: unique.contains(where: store.quotaStore.isRefreshing) ? L10n.text("正在读取额度。") : nil)
            refresh = button
        }
        form.section(L10n.text("成员"), trailing: simulate)
        let now = Date()
        let notices = members.map { $0?.notice(at: now) }
        let shared = notices.count > 1 && Set(notices).count == 1 ? notices[0] : nil
        if let shared {
            let message = members.allSatisfy { $0?.authentication.method == .unconfigured }
                ? L10n.text("尚未配置认证，暂不分配请求") : shared
            form.note(L10n.text("全部模型：{value}", message))
        }
        for (index, key) in route.members.enumerated() {
            let backup = route.standby.contains(key)
            let totalWeight = route.weights.filter { route.standby.contains($0.key) == backup }.values.reduce(0.0) { $0 + Double($1) }
            if let child = store.childRoute(key) {
                let button = ToolButton(child.name) { [weak self] in self?.edit(child) }
                form.row(backup ? L10n.text("后备路由") : L10n.text("子路由"), button)
            } else if let member = members[index] {
                let weight = route.strategy == .weight ? route.weights[key] : nil
                let share = weight.flatMap { totalWeight > 0 ? RouteMember.share($0, total: totalWeight) : nil }
                let role = [backup ? L10n.text("仅作后备") : nil, share].compactMap { $0 }
                appendMember(member, position: route.strategy == .order ? index + 1 : nil,
                             role: role.joined(separator: L10n.text("，")), notice: shared == nil ? notices[index] : nil, to: form)
            } else {
                form.note(L10n.text("{value}  已删除的模型", index + 1))
            }
        }
        let accounts = SettingsFormView()
        var shown = Set<String>()
        for status in members.compactMap({ $0 }) {
            let provider = status.member.provider
            let mapped = status.modelSpecific
            guard mapped || shown.insert(provider.id).inserted else { continue }
            let readings = SettingsFormView()
            if !status.account.isEmpty { readings.note(status.account) }
            status.appendQuota(to: readings)
            if let credits = provider.budget?.credits {
                readings.note(L10n.text("保留余额 {value}", String(format: "$%.2f", Double(credits.reserveCents) / 100)))
            }
            if let failure = store.quotaStore.refreshFailures[provider.id] { readings.note(failure) }
            guard !readings.arrangedSubviews.isEmpty else { continue }
            accounts.section(mapped ? status.member.title : provider.name)
            accounts.add(readings)
        }
        form.group()
        if !accounts.arrangedSubviews.isEmpty {
            if let refresh { accounts.add(refresh) }
            quotaDisclosure = form.disclosure(L10n.text("账户与额度"), content: accounts,
                                             expanded: sameRoute && quotaDisclosure?.isExpanded == true)
        }
        let terms = store.disclosures(of: route.members)
        if !terms.isEmpty {
            let notes = SettingsFormView()
            for value in terms { ProviderSettingsLayout.disclosure(value, in: notes) }
            termsDisclosure = form.disclosure(L10n.text("订阅说明"), content: notes,
                                              expanded: sameRoute && termsDisclosure?.isExpanded == true)
        }
        ProviderSettingsLayout.replace(detail, with: form, preservingScroll: sameRoute)
    }

    private func simulateSelection() {
        guard let route = selected else { return }
        let id = store.gateway.id
        simulate.isEnabled = false
        store.runRequest({ try $0.previewModelRoute(gatewayID: id, route: route) }) { [weak self] result in
            guard let self else { return }
            simulate.isEnabled = true
            guard selected == route, id == store.gateway.id, simulate.window != nil else { return }
            preview = routePreview(store, result)
            preview?.show(relativeTo: simulate.bounds, of: simulate, preferredEdge: .maxY)
        }
    }

    private func appendMember(_ status: RouteMemberStatus, position: Int?, role: String,
                              notice: String?, to form: SettingsFormView) {
        let member = status.member
        let editProvider = { [weak self] in
            guard let self else { return }
            SettingsControls.sheet(in: view.window, size: NSSize(width: 685, height: 550)) { dismiss in
                ProviderEditorSessionController(store: self.store, provider: member.provider, dismiss: dismiss)
            }
        }
        let rank = position.map { ProviderSettingsLayout.caption(String($0)) }
        rank?.alignment = .right
        rank?.font = .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        rank?.widthAnchor.constraint(equalToConstant: 18).isActive = true
        let identity = [member.provider.name, notice == nil ? "" : role].filter { !$0.isEmpty }.joined(separator: L10n.text("，"))
        let link = ProviderSettingsLayout.modelLink(member.model.displayName, subtitle: identity,
            metric: notice ?? (role.isEmpty ? nil : role),
            action: L10n.text("编辑提供商「{value}」", member.provider.name),
            extra: status.account.isEmpty ? nil : status.account, leading: rank, perform: editProvider)
        let menu = NSMenu.workspace()
        menu.command(L10n.text("编辑提供商…"), editProvider)
        link.menu = menu
        if status.authentication.awaitsSignIn, let action = status.authentication.loginAction {
            let button = ToolButton(L10n.text(action.label)) { [weak self] in
                self?.startingLogin = true
                self?.store.startAuthentication(member.provider.id)
            }
            button.controlSize = .small
            ProviderSettingsLayout.disabled(button, when: store.isUpdatingRoutes ? L10n.text("正在处理配置。") : nil)
            let row = ToolUI.row(link, button)
            row.distribution = .fill
            form.add(row)
        } else {
            form.add(link)
        }
    }

    private func edit(_ route: ModelRoute) {
        let key = RelatedEditorID(kind: .route(gateway: store.gateway.id), peer: store.peerID, id: route.recordKey)
        guard !RelatedEditorWindows.shared.showIfOpen(key) else { return }
        SettingsControls.sheet(in: view.window, size: ModelRouteEditorController.sheetSize) { dismiss in
            ModelRouteEditorController(store: self.store, route: route, dismiss: dismiss)
        }
    }

    private func deleteRoute(_ route: ModelRoute) {
        let impacts = { [store] in store.routeImpacts(removing: [route.recordKey]) }
        if !impacts().isEmpty, let window = view.window {
            removalReview = .routes(in: window, title: L10n.text("删除模型路由？"),
                                    detail: L10n.text("删除「{value}」。其中的提供商模型保留。选择了此路由的会话需要重新选择模型。", route.name),
                                    action: L10n.text("删除"), store: store, providerID: nil, impacts: impacts) { [weak self] _ in
                self?.store.deleteModelRoute(route.recordKey)
            }
            return
        }
        ToolUI.confirm(in: view.window, title: L10n.text("删除模型路由？"),
            detail: L10n.text("删除「{value}」。其中的提供商模型保留。选择了此路由的会话需要重新选择模型。", route.name),
            action: L10n.text("删除"), destructive: true) { [weak self] in self?.store.deleteModelRoute(route.recordKey) }
    }
}

private struct RouteOverviewState: Equatable {
    let route: ModelRoute?
    let providers: [ProviderSummary]
    let quota: [String: QuotaObservation]
    let quotaFailures: [String: String]
    let usage: UsageDisplay
    let busy: Bool
    let canCreate: Bool
    let canCompact: Bool
}

@MainActor private struct RouteMemberStatus {
    let store: DeviceStore
    let member: RouteMember
    let route: ModelRoute?
    private var overrides: [QuotaLimit] { route?.quotaLimits[member.provider.id] ?? [] }
    private var limits: [QuotaLimit] {
        overrides + member.provider.quotaLimits.filter { rule in !overrides.contains { $0.windowId == rule.windowId } }
    }
    var authentication: ProviderAuthenticationDescription { member.provider.authentication }
    private var usesAntigravity: Bool { member.provider.authenticationSource == .antigravityCli }
    private var quota: QuotaObservation? { store.providerQuotas[member.provider.id] }
    var modelSpecific: Bool { usesAntigravity || quota?.windows.contains(where: \.hasModelMapping) == true }
    private var windows: [QuotaWindowObservation] {
        (quota?.windows ?? []).compactMap { window in
            guard (!usesAntigravity || window.hasModelMapping), window.applies(to: member.model.providerModelId) else { return nil }
            guard overrides.contains(where: { $0.windowId == window.id }) else { return window }
            // The observation is account-wide. Scope the rule label to this view only.
            var copy = window
            var policy = window.policy ?? QuotaPolicyObservation(routeName: nil, dailyUsedPercent: nil, dailyResetAtMs: nil)
            policy.routeName = route?.name
            copy.policy = policy
            return copy
        }
    }

    var account: String {
        let source = member.provider.composition.subscriptionName ?? (authentication.method == .unconfigured ? nil : authentication.method.label)
        let account = authentication.accountLabel.map { L10n.text("账户 …{value}", $0) }
        let status = member.provider.composition.usesACPSubscription ? L10n.text("执行目标已配置")
            : authentication.method == .oAuth && !authentication.awaitsSignIn ? L10n.text("已登录") : nil
        return [source == member.provider.name ? nil : source, account, status].compactMap { $0 }.joined(separator: L10n.text("，"))
    }

    func appendQuota(to form: SettingsFormView) {
        if !usesAntigravity, quota?.available == false { form.note(QuotaStatusText.limitedObservation) }
        QuotaPresentation.group(windows: windows, limits: limits, freshness: quota?.freshness ?? .unknown,
                                display: store.usageDisplay, in: form)
        if !modelSpecific {
            let reported = Set(windows.map(\.id))
            for rule in limits where !reported.contains(rule.windowId) {
                let owner = overrides.contains { $0.windowId == rule.windowId } ? route?.name : nil
                let source = owner.map { L10n.text("路由「{value}」", $0) } ?? L10n.text("提供商上限")
                let summary = rule.summary(source: source, display: store.usageDisplay)
                form.note([QuotaPresentation.windowName(rule.windowId), summary].joined(separator: L10n.text("，")))
            }
        }
        if !usesAntigravity {
            for balance in quota?.balances ?? [] { QuotaPresentation.balance(balance, fresh: quota?.freshness == .fresh, in: form) }
        }
        if let quota, let status = QuotaStatusText.inline(quota),
           quota.problem != nil || (!usesAntigravity && !authentication.awaitsSignIn) {
            form.note(status)
        }
    }

    func notice(at time: Date) -> String? {
        if authentication.awaitsSignIn { return authentication.loginAction == nil ? L10n.text("需要登录") : nil }
        if authentication.method == .unconfigured { return L10n.text("未配置认证") }
        guard !limits.isEmpty else { return nil }
        if member.provider.composition.quotaSource == .arkCodingUsage && !member.provider.quotaAuthentication.bindingConfirmed { return L10n.text("额度来源待确认") }
        if usesAntigravity, let quota {
            let mapped = quota.windows.filter(\.hasModelMapping)
            if limits.contains(where: { limit in !mapped.contains { $0.id == limit.windowId } }) {
                return L10n.text("缺少模型映射")
            }
            let current = Set(QuotaPresentation.project(quota.windows, limits: limits, freshness: quota.freshness,
                                                        display: .used, now: time).windows.filter(\.current).map(\.id))
            if !mapped.contains(where: { current.contains($0.id) }) || windows.contains(where: { window in
                !current.contains(window.id) && limits.contains { $0.windowId == window.id }
            }) {
                return L10n.text("等待读取额度")
            }
        } else if quota?.freshness != .fresh {
            return L10n.text("等待读取额度")
        }
        let readings = QuotaPresentation.project(windows, limits: limits, freshness: quota?.freshness ?? .unknown,
                                                 display: .used, now: time)
        return readings.windows.first { $0.current && $0.tone == .limit }?.status.map { L10n.text($0) }
    }
}
