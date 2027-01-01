import AppKit
import VeluneBindings

/// Official organization reporting has its own credentials and never controls routing.
@MainActor final class ProviderBillingController: NSViewController {
    private let store: DeviceStore
    private let providerID: String
    private let service: BillingService
    private let close: () -> Void
    private var status: ProviderBillingStatus?
    private var enabled = false
    private var organization = ""
    private var scope = 0
    private var scopeID = ""
    private var key = ""
    private var confirmed = false
    private var loaded = false
    private var reading = false
    private var readQueued = false
    private var saving = false
    private var readProblem: String?
    private var saveProblem: String?
    private let configuration = SettingsFormView()
    private let report = SettingsFormView()
    private let issue = ToolUI.label("", secondary: true, lines: 0)
    private var rateLimitsExpanded = false
    private var reportDetailsExpanded = false
    private var watch: Task<Void, Never>?
    private lazy var saveButton = ToolButton(L10n.text("保存查询配置")) { [weak self] in self?.save() }
    private let refreshFeedback = ReloadFeedback()
    private lazy var refresh = ToolButton(L10n.text("刷新账单")) { [weak self] in self?.read(refresh: true) }

    init(store: DeviceStore, providerID: String, service: BillingService, dismiss: @escaping () -> Void) {
        self.store = store
        self.providerID = providerID
        self.service = service
        close = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    deinit { watch?.cancel() }

    override func loadView() {
        let form = SettingsFormView()
        form.add(issue)
        form.add(configuration)
        form.add(report)
        let done = ToolButton(L10n.text("完成"), key: "\u{1b}") { [weak self] in self?.close() }
        view = ProviderSettingsLayout.page(SettingsControls.scroll(form, inset: 6), header: ToolUI.heading(L10n.text("用量与账单")),
            footer: ToolUI.row(refresh, NSView(), done))
        let store = self.store
        watch = Task { @MainActor [weak self] in
            let changes = store.dataChanges([.providerBilling])
            self?.read(refresh: false)
            for await _ in changes {
                guard !Task.isCancelled else { return }
                self?.read(refresh: false)
            }
        }
        issue.stringValue = L10n.text("正在读取账单配置…")
    }

    private var scopeName: String { service == .openAi ? L10n.text("项目") : L10n.text("工作区") }
    private var valid: Bool {
        !enabled || (!organization.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && (scope == 0 || !scopeID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            && (!key.isEmpty || status?.authentication.configured == true) && confirmed)
    }

    private func renderConfiguration() {
        configuration.clear()
        guard loaded else { return }
        configuration.section(L10n.text("组织查询配置"))
        configuration.add(ToolToggle(L10n.text("查询组织用量与账单"), checked: enabled) { [weak self] value in
            self?.enabled = value
            self?.renderConfiguration()
        })
        if enabled {
            configuration.row(L10n.text("组织 ID"), ProviderSettingsLayout.field(L10n.text("组织 ID"), organization) { [weak self] value in
                self?.organization = value
                self?.updateActions()
            })
            configuration.row(L10n.text("统计范围"), ToolPicker([L10n.text("整个组织"), scopeName, "API key"], selected: scope) { [weak self] index in
                self?.scope = index
                self?.renderConfiguration()
            })
            configuration.note(L10n.text("统计范围内所有客户端的消费，同一范围只计一次。"))
            if scope != 0 {
                let name = scope == 1 ? "\(scopeName) ID" : L10n.text("API key ID（非密钥）")
                configuration.row(name, ProviderSettingsLayout.field(name, scopeID) { [weak self] value in
                    self?.scopeID = value
                    self?.updateActions()
                })
            }
            configuration.row(L10n.text("组织查询 Key"), SettingsControls.field(L10n.text("组织查询 Key"), value: key,
                prompt: status?.authentication.configured == true ? L10n.text("留空保留") : nil,
                secure: true) { [weak self] value in self?.key = value; self?.updateActions() })
            configuration.add(ToolToggle(L10n.text("确认凭据属于此组织，且模型 Key 对应所选范围"), checked: confirmed) { [weak self] value in
                self?.confirmed = value
                self?.updateActions()
            })
            configuration.note(service == .openAi ? L10n.text("使用有查询权限的 OpenAI Admin Key，与模型 Key 分开保存。")
                : L10n.text("使用有组织查询权限的 Admin Key。个人账户不支持 Admin API。"))
            if status?.authentication.configured == true && status?.authentication.bindingConfirmed == false {
                configuration.note(L10n.text("模型认证已变化，请重新确认关联后保存。"))
            }
        }
        configuration.add(saveButton)
        if status?.configuration != nil { configuration.note(L10n.text("关闭查询会删除查询凭据。")) }
        updateActions()
    }

    private func updateActions() {
        let processing = reading || saving || status?.refreshing == true ? L10n.text("正在处理账单配置。") : nil
        ProviderSettingsLayout.disabled(saveButton, when: processing ?? (!valid ? L10n.text("请填写并确认查询配置。") : nil))
        ProviderSettingsLayout.disabled(refresh, when: processing)
        saveButton.title = saving ? L10n.text("正在保存…") : saveProblem == nil ? L10n.text("保存查询配置") : L10n.text("重试保存")
        refresh.observeFeedback(refreshFeedback)
        refresh.title = readProblem == nil ? L10n.text("刷新账单") : L10n.text("重试读取")
        issue.stringValue = saveProblem ?? readProblem ?? (loaded ? "" : L10n.text("正在读取账单配置…"))
        issue.isHidden = issue.stringValue.isEmpty
    }

    private func renderReport() {
        report.clear()
        guard let status, status.configuration != nil else { return }
        report.section(L10n.text("本月报表（UTC）"))
        if status.refreshing { report.note(L10n.text("正在查询…")) }
        else if status.stale { report.note(L10n.text("上次报表已过期")) }
        if let problem = status.problem {
            report.note(L10n.diagnostic(problem))
            if status.authentication.bindingConfirmed && readProblem == nil {
                let retry = ToolButton(L10n.text("重试")) { [weak self] in self?.read(refresh: true) }
                retry.observeFeedback(refreshFeedback)
                ProviderSettingsLayout.disabled(retry, when: status.refreshing || reading || saving ? L10n.text("正在查询。") : nil)
                report.add(retry)
            }
        }
        if let value = status.report { appendReport(value) }
        else if status.problem == nil && !status.refreshing { report.note(L10n.text("尚未取得报表")) }
        let details = SettingsFormView()
        if let value = status.report {
            details.row(L10n.text("本地抓取"), ToolUI.label(date(value.observedAtMs)))
            details.row(L10n.text("官方数据更新"), ToolUI.label(value.dataRefreshedAtMs.map(date) ?? L10n.text("未报告")))
        }
        details.note(service == .anthropic
            ? L10n.text("官方 Analytics 通常延迟 4 小时，最长 24 小时。费用为折扣后、抵扣 credits 前金额。")
            : L10n.text("费用来自组织 Costs。文本生成用量来自 Completions Usage，两者覆盖的服务可能不同。"))
        details.note(L10n.text("充值余额请在官方控制台查看。支出限额与速率上限单独列出。"))
        report.disclosure(L10n.text("更新时间与说明"), content: details, expanded: reportDetailsExpanded).onChange = { [weak self] in
            self?.reportDetailsExpanded = $0
        }
    }

    private func appendReport(_ value: BillingReport) {
        func row(_ title: String, _ value: String) { report.row(title, ToolUI.label(value, lines: 0)) }
        row(L10n.text("已保存范围"), scopeLabel(value.configuration))
        row(L10n.text("统计区间"), L10n.text("{0} 至 {1}", date(value.startingAtMs), date(value.endingAtMs)))
        if let costs = value.costs {
            if costs.isEmpty { report.note(L10n.text("费用：此范围暂无记录")) }
            for cost in costs { row(L10n.text("本月费用"), money(cost.amount, cost.currency)) }
        }
        if let usage = value.usage {
            if usage.requests == 0 && usage.inputTokens == 0 && usage.outputTokens == 0 {
                report.note(L10n.text("用量：此范围暂无记录"))
            } else {
                row(service == .openAi ? L10n.text("文本生成请求") : L10n.text("请求数"), usage.requests.formatted())
                row(L10n.text("输入 Token（含缓存）"), AnalyticsFormat.tokens(usage.inputTokens))
                row(L10n.text("输出 Token"), AnalyticsFormat.tokens(usage.outputTokens))
                if let cached = usage.cachedInputTokens { row(L10n.text("其中缓存读取"), AnalyticsFormat.tokens(cached)) }
                if let created = usage.cacheCreationInputTokens { row(L10n.text("其中缓存创建"), AnalyticsFormat.tokens(created)) }
            }
        }
        if let limit = value.spendLimit {
            row(L10n.text("官方月度支出限额"), money(limit.amount, limit.currency))
            report.note(limit.enforced ? L10n.text("官方已启用此限制。") : L10n.text("官方未启用此限制。"))
        }
        if let limits = value.rateLimits {
            let details = SettingsFormView()
            for limit in limits {
                details.row(L10n.text("{0}（{1}）", limit.name, limit.limitType), ToolUI.label(limit.value.formatted()))
                if !limit.modelIds.isEmpty { details.note(limit.modelIds.joined(separator: L10n.text("、"))) }
            }
            report.disclosure(L10n.text("配置速率上限（{value}）", limits.count), content: details, expanded: rateLimitsExpanded).onChange = { [weak self] in
                self?.rateLimitsExpanded = $0
            }
        }
        for problem in value.problems { report.note(L10n.diagnostic(problem)) }
    }

    private func scopeLabel(_ configuration: BillingConfiguration) -> String {
        let suffix: String
        switch configuration.scope {
        case .organization: suffix = L10n.text("整个组织")
        case .project(let id): suffix = L10n.text("项目 {value}", id)
        case .workspace(let id): suffix = L10n.text("工作区 {value}", id)
        case .apiKey(let id): suffix = "API key \(id)"
        }
        return L10n.text("组织 {0}，范围：{1}", configuration.organizationId, suffix)
    }

    private func date(_ milliseconds: Int64) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyy-MM-dd HH:mm 'UTC'"
        return formatter.string(from: Date(timeIntervalSince1970: Double(milliseconds) / 1000))
    }

    private func money(_ amount: Double, _ currency: String) -> String {
        "\(currency) \(amount.formatted(.number.precision(.fractionLength(2...6))))"
    }

    private func read(refresh: Bool) {
        if reading || saving { if !refresh { readQueued = true }; return }
        if refresh {
            guard refreshFeedback.phase != .reading, status?.refreshing != true else { return }
            refreshFeedback.begin()
        }
        reading = true
        updateActions()
        store.readProviderBilling(providerID, refresh: refresh) { [weak self] result in
            guard let self else { return }
            reading = false
            switch result {
            case .success(let value):
                status = value
                if !value.refreshing { refreshFeedback.finish(succeeded: value.problem == nil) }
                readProblem = nil
                if !loaded {
                    if let config = value.configuration {
                        enabled = true
                        organization = config.organizationId
                        switch config.scope {
                        case .organization: scope = 0
                        case .project(let id), .workspace(let id): scope = 1; scopeID = id
                        case .apiKey(let id): scope = 2; scopeID = id
                        }
                    }
                    loaded = true
                    renderConfiguration()
                }
            case .failure(let error):
                readProblem = L10n.diagnostic(error.localizedDescription)
                refreshFeedback.finish(succeeded: false)
            }
            renderReport()
            updateActions()
            if readQueued { readQueued = false; read(refresh: false) }
        }
    }

    private func save() {
        guard !reading, !saving, valid else { return }
        let id = scopeID.trimmingCharacters(in: .whitespacesAndNewlines)
        let selected: BillingScope = scope == 0 ? .organization : scope == 2 ? .apiKey(id: id) :
            service == .openAi ? .project(id: id) : .workspace(id: id)
        let configuration = enabled ? BillingConfiguration(service: service,
            organizationId: organization.trimmingCharacters(in: .whitespacesAndNewlines), scope: selected) : nil
        saving = true
        updateActions()
        store.saveProviderBilling(providerID, configuration: configuration,
            authenticationEdit: key.isEmpty ? .keep : .setApiKey(value: key),
            confirmed: confirmed) { [weak self] result in
            guard let self else { return }
            saving = false
            switch result {
            case .success(let value):
                status = value
                key = ""
                readProblem = nil
                saveProblem = nil
                confirmed = false
                renderConfiguration()
            case .failure(let error): saveProblem = L10n.diagnostic(error.localizedDescription)
            }
            renderReport()
            updateActions()
            if readQueued { readQueued = false; read(refresh: false) }
        }
    }
}
