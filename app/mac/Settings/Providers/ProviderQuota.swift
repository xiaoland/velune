import AppKit
import VeluneBindings

/// When the quota was observed, or why it is missing.
enum QuotaStatusText {
    static let limitedObservation = L10n.text("额度观测显示受限；额外额度尚未完整查询，实际可用性以服务商响应为准。")
    static func status(_ quota: QuotaObservation, problem: String? = nil) -> QuotaStatusDisplay {
        quotaStatusDisplay(quota: quota, problem: problem ?? quota.problem.map { L10n.diagnostic($0) }, lastReading: false)
    }
    static func detail(_ quota: QuotaObservation?, problem: String? = nil) -> String {
        guard let quota else { return L10n.text("正在读取额度…") }
        return QuotaTimeFormat.text(status(quota, problem: problem).detail)
    }
    static func inline(_ quota: QuotaObservation?, problem: String? = nil) -> String? {
        guard let quota else { return L10n.text("正在读取额度…") }
        return status(quota, problem: problem).inline.map { QuotaTimeFormat.text($0) }
    }
    static func summary(_ quota: QuotaObservation?) -> String {
        detail(quota)
    }
}

@MainActor enum QuotaPresentation {
    /// Wording the core owns; clients never rebuild it from ids or numbers.
    nonisolated static func windowName(_ id: String, windowMs: Int64? = nil) -> String {
        L10n.text(quotaWindowName(id: id, windowMs: windowMs))
    }
    nonisolated static func ceiling(_ limit: UInt8, _ display: UsageDisplay, reached: Bool) -> String {
        L10n.text(quotaCeilingText(limit: limit, display: display, reached: reached))
    }
    nonisolated static func limitOption(_ limit: UInt8, _ display: UsageDisplay) -> String {
        L10n.text(quotaLimitOption(limit: limit, display: display))
    }
    nonisolated static func balanceName(_ balance: QuotaBalanceObservation) -> String {
        L10n.text(quotaBalanceName(id: balance.id, unit: balance.unit))
    }

    /// What every client shows for these windows; the core owns the wording, order and risk.
    nonisolated static func project(_ windows: [QuotaWindowObservation], limits: [QuotaLimit], freshness: QuotaFreshness,
                        recorded: Bool = false, display: UsageDisplay, showsModels: Bool = false,
                        now: Date = Date()) -> QuotaGroupDisplay {
        projectQuotaGroup(windows: windows, limits: limits, freshness: freshness, recorded: recorded, display: display,
                          nowMs: Int64(now.timeIntervalSince1970 * 1_000), modelsInView: showsModels)
    }

    /// Lay one account's windows out on a shared grid. A form row cannot give them one, so the group is one row.
    @discardableResult
    static func group(windows: [QuotaWindowObservation], limits: [QuotaLimit], freshness: QuotaFreshness,
                      display: UsageDisplay, showsModels: Bool = false,
                      in form: SettingsFormView) -> QuotaGroupView {
        let projected = project(windows, limits: limits, freshness: freshness, display: display, showsModels: showsModels)
        let view = QuotaGroupView()
        view.update(projected)
        if !projected.windows.isEmpty { form.add(view) }
        return view
    }

    static func balance(_ balance: QuotaBalanceObservation, fresh: Bool, in form: SettingsFormView) {
        let value = ToolUI.label(balance.formatted, secondary: !fresh)
        value.font = .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        form.row(balanceName(balance), value)
    }
}

@MainActor final class ProviderQuotaController: NSViewController {
    private let store: DeviceStore
    private let providerID: String?
    private var limits: [QuotaLimit]
    private let subscriptionTarget: ExecutionBackend?
    private let didChange: ([QuotaLimit]) -> Void
    private lazy var observation = ToolObservation { [weak self] in self?.update() }
    private var signature: Signature?
    private var quotaRead: Task<Void, Never>?
    private var account: ProviderAccountReport?

    private struct Signature: Equatable {
        let provider: ProviderSummary?
        let quota: QuotaObservation?
        let usage: UsageDisplay
        let busy: Bool
        let refreshFailure: String?
    }

    init(store: DeviceStore, providerID: String?, limits: [QuotaLimit], subscriptionTarget: ExecutionBackend?, changed: @escaping ([QuotaLimit]) -> Void) {
        self.store = store
        self.providerID = providerID
        self.limits = limits
        self.subscriptionTarget = subscriptionTarget
        didChange = changed
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    deinit { quotaRead?.cancel() }

    override func loadView() {
        view = NSView()
        observation.watch(store)
        update()
        if let providerID, !signedOut, !targetChanged { startReadingQuota(providerID) }
    }

    private var provider: ProviderSummary? { store.providers.first { $0.id == providerID } }
    private var quota: QuotaObservation? { targetChanged ? nil : providerID.flatMap { store.providerQuotas[$0] } }
    private var usesAntigravity: Bool {
        if case .antigravityCli = subscriptionTarget { return true }
        return false
    }
    private var signedOut: Bool { provider?.authentication.awaitsSignIn ?? true }
    private var targetChanged: Bool {
        guard let subscriptionTarget, let provider else { return false }
        return subscriptionTarget != provider.executionBackend
    }

    private func startReadingQuota(_ id: String) {
        let store = self.store
        quotaRead = Task { @MainActor in
            let changes = store.dataChanges([.providerQuota])
            store.readProviderQuotas([id])
            for await _ in changes {
                guard !Task.isCancelled else { return }
                store.readProviderQuotas([id])
            }
        }
    }

    private func update() {
        account?.updateIdentity()
        let next = Signature(provider: provider, quota: quota, usage: store.usageDisplay, busy: store.isSubmittingProviderLogin,
                             refreshFailure: providerID.flatMap { store.quotaStore.refreshFailures[$0] })
        guard next != signature else { return }
        signature = next
        render()
    }

    private func render() {
        let form = SettingsFormView(grouped: true)
        let quotaHeading = form.section(L10n.text("额度"))
        quotaHeading.toolTip = QuotaStatusText.detail(quota)
        if let provider, provider.composition.quotaSource == .arkCodingUsage {
            form.note(provider.quotaAuthentication.bindingConfirmed ? L10n.text("额度来源由用户关联，账户归属未自动核验。") :
                L10n.text("额度来源尚未确认关联，有上限时暂停派发。请在连接页配置或重新确认。"))
        }
        if let id = providerID, !targetChanged, !signedOut {
            let refresh = store.quotaStore.refreshButton(L10n.text("刷新"), providers: [id])
            ProviderSettingsLayout.disabled(refresh, when: store.quotaStore.isRefreshing(id) || (usesAntigravity && store.isSubmittingProviderLogin) ? L10n.text("正在读取额度。") : nil)
            let history = ToolButton(L10n.text("历史…")) { [weak self] in
                guard let self else { return }
                SettingsControls.sheet(in: view.window, size: NSSize(width: 650, height: 560)) { dismiss in
                    QuotaHistoryController(store: self.store, providerID: id, dismiss: dismiss)
                }
            }
            form.add(ToolUI.row(history, refresh, NSView()))
            if let failure = signature?.refreshFailure { form.note(failure) }
            appendQuota(to: form)
        } else if targetChanged || (providerID == nil && subscriptionTarget != nil) {
            form.note(L10n.text("保存执行目标后读取额度。"))
        } else {
            form.note(providerID == nil ? L10n.text("保存提供商并配置认证后读取额度。") : L10n.text("配置认证后读取额度。"))
        }
        appendLimits(to: form)
        if let id = providerID, provider?.composition.authenticationSource == .codexOAuth {
            if account == nil { account = ProviderAccountReport(store: store, providerID: id) }
            if let report = account?.form {
                if let previous = report.superview as? NSStackView { previous.removeArrangedSubview(report) }
                report.removeFromSuperview()
                form.add(report)
            }
        } else { account = nil }
        ProviderSettingsLayout.replace(view, with: form, preservingScroll: true)
    }

    private func appendQuota(to form: SettingsFormView) {
        if let provider, provider.composition.usesACPSubscription {
            let destination = provider.composition.cliSSHDestination
            form.row(L10n.text("执行目标"), ToolUI.label(destination.map { "SSH \($0)" } ?? (store.transport?.isRemote == true ? L10n.text("提供商所在设备") : L10n.text("本机"))))
        }
        if quota?.available == false { form.note(QuotaStatusText.limitedObservation) }
        let windows = quota?.windows ?? []
        // An Antigravity group without a model mapping reports a reading but cannot carry a ceiling.
        let ceilings = limits.filter { limit in !usesAntigravity || windows.contains { $0.id == limit.windowId && $0.hasModelMapping } }
        QuotaPresentation.group(windows: windows, limits: ceilings, freshness: quota?.freshness ?? .unknown,
                                display: store.usageDisplay, showsModels: true, in: form)
        for balance in quota?.balances ?? [] { QuotaPresentation.balance(balance, fresh: quota?.freshness == .fresh, in: form) }
        if let status = QuotaStatusText.inline(quota) { form.note(status) }
    }

    private func appendLimits(to form: SettingsFormView) {
        var ids: [String] = []
        let reported = quota?.windows.filter { !usesAntigravity || $0.hasModelMapping }.map(\.id) ?? []
        for id in reported + limits.map(\.windowId) where !ids.contains(id) { ids.append(id) }
        guard !(ids.isEmpty && quota?.balances.isEmpty == false) else { return }
        form.section(L10n.text("使用上限"))
        if ids.isEmpty {
            form.note(usesAntigravity ? L10n.text("报告了适用模型的额度组可以设置使用上限。") : L10n.text("取得额度后可为各窗口设置上限。"))
        }
        for id in ids {
            let title = QuotaPresentation.windowName(id, windowMs: quota?.windows.first { $0.id == id }?.windowMs)
            let saved = limit(id)
            if usesAntigravity, !reported.contains(id), let saved {
                form.row(title, ToolButton(L10n.text("移除上限")) { [weak self] in self?.removeLimit(id) })
                form.note(L10n.text("{value}。当前未取得模型映射。", QuotaPresentation.ceiling(saved, store.usageDisplay, reached: false)))
            } else {
                QuotaLimitControls.append(to: form, id: id, title: title, window: quota?.windows.first { $0.id == id },
                                          limit: limits.first { $0.windowId == id }, display: store.usageDisplay) { [weak self] value in
                    guard let self else { return }
                    limits.removeAll { $0.windowId == id }
                    if let value { limits.append(value) }
                    didChange(limits)
                    render()
                }
                if !reported.contains(id) { form.note(L10n.text("当前未报告此窗口")) }
            }
        }
        form.note(usesAntigravity
            ? L10n.text("上限适用于对应额度组的模型。已设上限的组失去模型映射时，暂停向此目标派发，直到恢复映射或保存移除上限。")
            : L10n.text("直连和未单独设限的路由使用这些上限。达到上限或读数过期时暂停派发。"))
    }

    private func limit(_ id: String) -> UInt8? { limits.first { $0.windowId == id }?.maxUsedPercent }

    private func removeLimit(_ id: String) {
        limits.removeAll { $0.windowId == id }
        didChange(limits)
        render()
    }
}
