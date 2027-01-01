import AppKit
import VeluneBindings

/// Account balances and reset entitlements are snapshots, separate from quota gates.
struct ProviderReportReadIdentity: Hashable {
    let store: ObjectIdentifier
    let gatewayID: String
    let revision: UInt64
    let providerID: String?
    @MainActor init(store: DeviceStore, providerID: String? = nil) {
        self.store = ObjectIdentifier(store)
        gatewayID = store.gateway.id
        revision = store.providerReportRevision
        self.providerID = providerID
    }
}

enum ProviderReportFormatting {
    static func timestamp(_ value: String) -> String {
        guard let date = ISO8601DateFormatter().date(from: value) else { return value }
        return date.formatted(date: .abbreviated, time: .standard)
    }
    static func milliseconds(_ value: Int64) -> String {
        Date(timeIntervalSince1970: Double(value) / 1_000).formatted(date: .abbreviated, time: .standard)
    }
    static func accountState(_ state: ProviderAccountState) -> String {
        switch state {
        case .unsupported: return L10n.text("此提供商不支持账户报告")
        case .unauthenticated: return L10n.text("需要登录账户")
        case .refreshing: return L10n.text("正在查询")
        case .expired: return L10n.text("认证已过期，请重新登录")
        case .available: return L10n.text("已取得账户报告")
        case .partialFailure: return L10n.text("部分数据未取得")
        case .failed: return L10n.text("查询失败，可刷新重试")
        }
    }
    static func accountFailureSource(_ source: ProviderAccountSource) -> String {
        switch source {
        case .usage: return L10n.text("账户余额")
        case .resets: return L10n.text("重置权益")
        case .profile: return L10n.text("账户用量")
        case .analyticsUsage: return L10n.text("按模型用量")
        }
    }
}

/// Refreshes the subscription's independently reported balances, entitlements
/// and daily profile, retaining the previous snapshot on a transient failure.
@MainActor final class ProviderAccountReport {
    let form = SettingsFormView()
    private let store: DeviceStore
    private let providerID: String
    private let compact: Bool
    private var identity: ProviderReportReadIdentity?
    private var status: ProviderAccountStatus?
    private var problem: String?
    private var reading = false
    private var task: Task<Void, Never>?
    private var expandedDetails: Set<String> = []

    init(store: DeviceStore, providerID: String, compact: Bool = false) {
        self.store = store
        self.providerID = providerID
        self.compact = compact
        read()
    }

    deinit { task?.cancel() }

    func updateIdentity() {
        if identity != ProviderReportReadIdentity(store: store, providerID: providerID) { read() }
    }

    private let refreshFeedback = ReloadFeedback()

    private func read(refresh: Bool = false) {
        if refresh {
            guard !reading, refreshFeedback.phase != .reading else { return }
            refreshFeedback.begin()
        } else {
            refreshFeedback.reset()
        }
        task?.cancel()
        let store = self.store
        let providerID = self.providerID
        let request = ProviderReportReadIdentity(store: store, providerID: providerID)
        if identity != request { status = nil; problem = nil }
        identity = request
        reading = true
        render()
        task = Task { @MainActor [weak self] in
            var first = true
            var changes = store.dataChanges([.providerAccount]).makeAsyncIterator()
            repeat {
                let force = refresh && first
                first = false
                let result = await withCheckedContinuation { continuation in
                    store.readProviderAccount(providerID, refresh: force) { continuation.resume(returning: $0) }
                }
                guard !Task.isCancelled, let self, identity == request else { return }
                switch result {
                case .success(let value):
                    status = value
                    problem = nil
                    reading = value.refreshing
                    if refresh, !reading { refreshFeedback.finish(succeeded: value.failures.isEmpty) }
                case .failure(let error):
                    problem = L10n.diagnostic(error.localizedDescription)
                    reading = false
                    if refresh { refreshFeedback.finish(succeeded: false) }
                }
                render()
            } while await changes.next() != nil && !Task.isCancelled
        }
    }

    private func render() {
        form.clear()
        let refresh = ToolButton(problem == nil ? L10n.text("刷新账户") : L10n.text("重试")) { [weak self] in self?.read(refresh: true) }
        refresh.observeFeedback(refreshFeedback)
        ProviderSettingsLayout.disabled(refresh, when: reading ? L10n.text("正在读取账户。") : nil)
        form.section(compact ? L10n.text("重置权益") : L10n.text("订阅账户"), trailing: refresh)
        if let problem { form.note(problem) }
        guard let status else {
            if reading { form.note(L10n.text("正在读取账户…")) }
            return
        }
        form.row(L10n.text("状态"), ToolUI.label(ProviderReportFormatting.accountState(status.state), lines: 0))
        if status.stale { form.note(L10n.text("上次账户快照已过期，以下保留上次结果。")) }
        let dates = SettingsFormView()
        func addTime(_ title: String, _ value: String) {
            dates.row(title, ToolUI.label(ProviderReportFormatting.timestamp(value), lines: 0))
        }
        if let fetchedAt = status.fetchedAt { addTime(L10n.text("本地抓取"), fetchedAt) }
        if compact {
            form.row(L10n.text("可用重置权益"), ToolUI.label(status.bankedResets?.availableCount.map {
                L10n.text("{value} 次", $0.formatted())
            } ?? L10n.text("未报告")))
            if let grants = status.bankedResets?.grants, !grants.isEmpty { appendGrants(grants) }
            if let observed = status.resetCountObservedAt { addTime(L10n.text("权益次数抓取"), observed) }
            if !dates.arrangedSubviews.isEmpty { disclose(L10n.text("更新时间"), key: "times", content: dates) }
            for failure in status.failures where failure.source == .resets {
                form.note(L10n.diagnostic(failure.message))
            }
            return
        }
        let amount = status.credits?.unlimited == true ? L10n.text("不限量（提供商报告）") : status.credits?.balance ?? L10n.text("未报告")
        form.row(L10n.text("credits 余额"), ToolUI.label(amount))
        if let hasCredits = status.credits?.hasCredits { form.row(L10n.text("credits 可用"), ToolUI.label(hasCredits ? L10n.text("是") : L10n.text("否"))) }
        form.row(L10n.text("可用重置权益"), ToolUI.label(status.bankedResets?.availableCount.map { L10n.text("{value} 次", $0.formatted()) } ?? L10n.text("未报告")))
        if let grants = status.bankedResets?.grants {
            if grants.isEmpty { form.note(L10n.text("当前没有重置权益明细")) } else { appendGrants(grants) }
        } else { form.note(L10n.text("重置权益明细未取得")) }
        if let observed = status.creditsObservedAt { addTime(L10n.text("余额抓取"), observed) }
        if let observed = status.resetCountObservedAt { addTime(L10n.text("权益次数抓取"), observed) }
        if let observed = status.resetGrantsObservedAt { addTime(L10n.text("权益明细抓取"), observed) }
        if !status.staleSources.isEmpty {
            form.note(L10n.text("已过期：{value}", status.staleSources.map(ProviderReportFormatting.accountFailureSource).joined(separator: L10n.text("、"))))
        }
        for failure in status.failures {
            form.note(L10n.text("{0}：{1}", ProviderReportFormatting.accountFailureSource(failure.source), L10n.diagnostic(failure.message)))
        }
        if let profile = status.profile {
            let report = SettingsFormView()
            appendProviderAccountProfile(profile, to: report)
            disclose(L10n.text("账户用量"), key: "profile", content: report)
        }
        dates.note(L10n.text("credits 按提供商原始单位显示。重置权益按次数显示。两者独立于 Token、费用和使用上限。"))
        disclose(L10n.text("更新时间与说明"), key: "times", content: dates)
    }

    private func appendGrants(_ grants: [ProviderAccountResetGrant]) {
        let detail = SettingsFormView()
        for grant in grants {
            detail.section(grant.title ?? grant.resetType)
            detail.row(L10n.text("提供商状态"), ToolUI.label(grant.status))
            if let expires = grant.expiresAt { detail.row(L10n.text("到期"), ToolUI.label(ProviderReportFormatting.timestamp(expires))) }
            if let given = grant.grantedAt { detail.row(L10n.text("发放"), ToolUI.label(ProviderReportFormatting.timestamp(given))) }
            if let description = grant.description { detail.note(description) }
        }
        disclose(L10n.text("重置权益明细（{value}）", grants.count), key: "grants", content: detail)
    }

    private func disclose(_ title: String, key: String, content: NSView) {
        form.disclosure(title, content: content, expanded: expandedDetails.contains(key)).onChange = { [weak self] expanded in
            if expanded { self?.expandedDetails.insert(key) } else { self?.expandedDetails.remove(key) }
        }
    }
}
