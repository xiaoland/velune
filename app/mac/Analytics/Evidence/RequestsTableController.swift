import AppKit
import VeluneBindings

@MainActor
final class RequestsTableController: AnalyticsPage {
    override var pageTitle: String { L10n.text("请求") }
    override var exportScopeLabel: String { label + " / " + issueTitle }
    override var exportQuery: EvidenceQuery? {
        var value = query
        let selected = table.table.selectedRow
        if rows.indices.contains(selected) { value.filter.requestId = rows[selected].value.requestId }
        return value
    }

    let label: String
    private(set) var query: EvidenceQuery
    private let sorts: [EvidenceSort] = [.latency, .firstOutput, .recent, .inputTokens]
    let table = AnalyticsTable([.init(L10n.text("请求时间 / 模型"), 167), .init(L10n.text("状态"), 105),
                                .init(L10n.text("耗时"), 82, numeric: true), .init("TTFT", 82, numeric: true),
                                .init(L10n.text("尝试"), 55, numeric: true), .init(L10n.text("提供商"), 115), .init(L10n.text("代理"), 100),
                                .init(L10n.text("输入"), 76, numeric: true), .init(L10n.text("输出"), 76, numeric: true),
                                .init(L10n.text("缓存读"), 76, numeric: true), .init(L10n.text("缓存写"), 76, numeric: true),
                                .init(L10n.text("推理"), 76, numeric: true), .init(L10n.text("生成 Token/s"), 98, numeric: true),
                                .init(L10n.text("估算费用"), 108, numeric: true)], label: L10n.text("匹配的请求"))
    private(set) var rows: [ObservedRequest] = []
    private var cursor: String?
    private lazy var more = Self.button(L10n.text("加载更多")) { [weak self] in self?.load(append: true) }

    private var issueTitle: String {
        switch query.filter.issue {
        case .failure: L10n.text("失败与未完成")
        case .rateLimited: L10n.text("HTTP 429 限流")
        case .timeout: L10n.text("超时")
        case .slow: L10n.text("慢请求（耗时 ≥ {value}）", AnalyticsFormat.ms(query.filter.minimumLatencyMs))
        case nil: L10n.text("全部请求")
        }
    }

    init(_ analytics: AnalyticsStore, query: EvidenceQuery, label: String) {
        self.query = query
        self.label = label
        super.init(analytics, scope: query.scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(issueTitle, detail: label)
        let sort = NSSegmentedControl(labels: [L10n.text("耗时降序"), L10n.text("TTFT 降序"), L10n.text("时间倒序"), L10n.text("输入降序")], trackingMode: .selectOne,
                                      target: self, action: #selector(changeSort(_:)))
        sort.selectedSegment = sorts.firstIndex(of: query.sort) ?? 0
        add(sort, fill: false)
        add(table.scroll)
        add(more, fill: false)
        add(status)
        table.open = { [weak self] in self?.openRequest($0) }
        table.selectionChanged = { [weak self] in self?.updateActions() }
        refresh()
    }

    func openRequest(_ index: Int) {
        guard rows.indices.contains(index) else { return }
        push(RequestDetailController(analytics, scope: scope, requestID: rows[index].value.requestId))
    }
    @objc private func changeSort(_ control: NSSegmentedControl) {
        guard sorts.indices.contains(control.selectedSegment) else { return }
        query.sort = sorts[control.selectedSegment]
        refresh()
    }
    override func refresh() { load(append: false) }
    private func load(append: Bool) {
        var next = query
        next.cursor = append ? cursor : nil
        if !append { more.isHidden = true }
        read(.evidence(query: next), more: more) { [weak self] result in
            guard let self, case .evidence(let page) = result else { return }
            rows = (append ? rows : []) + page.requests
            cursor = page.nextCursor
            table.update(rows.map {
                let r = $0.value
                return ["\(AnalyticsFormat.time(r.terminalAtMs))  \(r.providerModelId)", AnalyticsFormat.requestStatus(r),
                        AnalyticsFormat.ms(r.elapsedMs), AnalyticsFormat.ms(r.firstOutputMs), String(r.attemptIndex),
                        r.providerName, r.runtimeName ?? r.runtimeId ?? "—", AnalyticsFormat.tokens(r.inputTokens),
                        AnalyticsFormat.tokens(r.outputTokens), AnalyticsFormat.tokens(r.cacheReadInputTokens ?? r.cachedInputTokens),
                        AnalyticsFormat.tokens(r.cacheCreationInputTokens), AnalyticsFormat.tokens(r.reasoningOutputTokens),
                        AnalyticsFormat.rate(r.generationTokensPerSecond), $0.cost.map { AnalyticsFormat.costs([$0]) } ?? "—"]
            }, ids: rows.map { $0.value.requestId })
            more.isHidden = cursor == nil
            status.stringValue = rows.isEmpty ? L10n.text("没有匹配请求") : L10n.text("已显示 {0} / {1} 次尝试", rows.count, page.total)
            updateActions()
        }
    }
}
