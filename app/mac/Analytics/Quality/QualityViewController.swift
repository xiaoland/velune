import AppKit
import VeluneBindings

@MainActor
final class QualityViewController: AnalyticsPage {
    override var pageTitle: String { L10n.text("速度与质量") }
    override var exportQuery: EvidenceQuery? {
        guard hasResults else { return nil }
        var filter = EvidenceFilter.all
        filter.providerModelId = model
        var selectedScope = scope
        if let row = selected {
            selectedScope.providerId = row.providerId
            selectedScope.modelKey = row.modelKey
        }
        return EvidenceQuery(scope: selectedScope, kind: .request, filter: filter, sort: .latency)
    }
    override var exportScopeLabel: String {
        selected.map { "\($0.providerName) / \($0.modelId)" } ?? model ?? pageTitle
    }
    let ranking = QualityBreakdownTable()
    private let models = NSPopUpButton()
    private var model: String?
    private var hasResults = false
    private var modelIDs: [String] = []
    private var issueButtons: [NSButton] = []
    private let issues: [RequestIssue] = [.failure, .rateLimited, .timeout, .slow]

    private var selected: QualityRank? {
        let row = ranking.content.table.selectedRow
        return ranking.rows.indices.contains(row) ? ranking.rows[row] : nil
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: L10n.text("按提供商与模型配置比较网关请求"))
        models.target = self
        models.action = #selector(changeModel)
        models.addItem(withTitle: L10n.text("全部模型"))
        models.setAccessibilityLabel(L10n.text("锁定模型对比线路"))
        let trend = Self.button(L10n.text("每日输出速率…")) { [weak self] in
            guard let self else { return }
            push(OutputRateController(analytics, scope: scope))
        }
        let execution = Self.button(L10n.text("代理执行对比…")) { [weak self] in
            guard let self else { return }
            push(ExecutionComparisonController(analytics, scope: scope))
        }
        add(Self.row([models, trend, execution]), fill: false)
        add(ranking.content.scroll)
        issueButtons = issues.map { issue in Self.button("") { [weak self] in
            if let self, let selected { open(selected, issue: issue) }
        } }
        add(Self.row(issueButtons), fill: false)
        add(status)
        ranking.content.selectionChanged = { [weak self] in self?.updateIssues() }
        ranking.content.open = { [weak self] index in
            guard let self, ranking.rows.indices.contains(index) else { return }
            open(ranking.rows[index], issue: nil)
        }
        updateIssues()
        refresh()
    }

    @objc private func changeModel() {
        let index = models.indexOfSelectedItem - 1
        let next = modelIDs.indices.contains(index) ? modelIDs[index] : nil
        guard next != model else { return }
        model = next
        hasResults = false
        ranking.update([])
        updateIssues()
        refresh()
    }
    override func refresh() {
        status.isHidden = false
        read(.quality(scope: scope, providerModelId: model)) { [weak self] result in
            guard let self, case .quality(let rows) = result else { return }
            if model == nil {
                modelIDs = Set(rows.map(\.modelId).filter { !$0.isEmpty }).sorted()
                models.removeAllItems()
                models.addItems(withTitles: [L10n.text("全部模型")] + modelIDs)
                models.selectItem(at: 0)
            }
            hasResults = true
            ranking.update(rows)
            status.isHidden = !rows.isEmpty
            if rows.isEmpty { status.stringValue = L10n.text("这个范围内没有网关请求") }
            updateIssues()
        }
    }

    private func updateIssues() {
        let row = selected
        let failed = row.map { $0.totals.failedCount + $0.totals.incompleteCount + $0.totals.rejectedCount }
        let failure = row.flatMap { value in failed.map { AnalyticsFormat.ratio($0, value.totals.requestCount) } } ?? "—"
        let values = [L10n.text("失败率 {value}", failure), L10n.text("429 限流 {value}", AnalyticsFormat.number(row?.rateLimited)),
                      L10n.text("超时 {value}", AnalyticsFormat.number(row?.timeouts)), L10n.text("慢请求 {value}", AnalyticsFormat.number(row?.slow))]
        let counts = [failed, row?.rateLimited, row?.timeouts, row?.slow]
        for (index, button) in issueButtons.enumerated() {
            button.title = values[index]
            button.isEnabled = (counts[index] ?? 0) > 0
            button.toolTip = row == nil ? L10n.text("先选择一条线路") : (button.isEnabled ? nil : L10n.text("此线路没有匹配请求"))
        }
        updateActions()
    }

    func open(_ row: QualityRank, issue: RequestIssue?) {
        var scoped = scope
        scoped.providerId = row.providerId
        scoped.modelKey = row.modelKey
        var filter = EvidenceFilter.all
        filter.providerModelId = model
        filter.issue = issue
        filter.minimumLatencyMs = issue == .slow ? row.totals.elapsedP95Ms : nil
        push(RequestsTableController(analytics, query: EvidenceQuery(scope: scoped, kind: .request, filter: filter, sort: .latency),
                                     label: "\(row.providerName) / \(row.modelId)"))
    }
}
