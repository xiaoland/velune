import AppKit
import VeluneBindings

@MainActor
final class TurnsTableController: AnalyticsPage {
    override var pageTitle: String { L10n.text("轮次排行") }
    override var exportScopeLabel: String { label + " / " + pageTitle }
    override var exportQuery: EvidenceQuery? {
        var value = query
        let selected = table.table.selectedRow
        if rows.indices.contains(selected) { value.filter.turnId = rows[selected].value.turnId }
        return value
    }
    let label: String
    let query: EvidenceQuery
    let table = AnalyticsTable([.init(L10n.text("时间"), 122), .init(L10n.text("模型 / 代理"), 133), .init(L10n.text("峰值占用"), 78, numeric: true),
                                .init(L10n.text("输入 Token"), 90, numeric: true), .init(L10n.text("Token（含缓存）"), 125, numeric: true)], label: L10n.text("轮次排行"))
    private(set) var rows: [ObservedTurn] = []
    private var cursor: String?
    private lazy var more = Self.button(L10n.text("加载更多")) { [weak self] in self?.load(append: true) }

    init(_ analytics: AnalyticsStore, query: EvidenceQuery, label: String) {
        self.query = query
        self.label = label
        super.init(analytics, scope: query.scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: label)
        add(table.scroll)
        add(more, fill: false)
        add(status)
        table.open = { [weak self] index in
            guard let self, rows.indices.contains(index) else { return }
            push(TurnDetailController(analytics, scope: scope, turnID: rows[index].value.turnId))
        }
        table.selectionChanged = { [weak self] in self?.updateActions() }
        refresh()
    }

    override func refresh() { load(append: false) }
    private func load(append: Bool) {
        var next = query
        next.cursor = append ? cursor : nil
        if !append { more.isHidden = true }
        read(.evidence(query: next), more: more) { [weak self] result in
            guard let self, case .evidence(let page) = result else { return }
            rows = (append ? rows : []) + page.turns
            cursor = page.nextCursor
            table.update(rows.map {
                let t = $0.value
                return [AnalyticsFormat.time(t.endedAtMs), t.modelLabel ?? t.runtimeName,
                        AnalyticsFormat.ratio(t.contextUtilizationRatio),
                        AnalyticsFormat.tokens($0.inputTokens), AnalyticsFormat.tokens($0.totalTokens)]
            }, ids: rows.map { $0.value.turnId })
            more.isHidden = cursor == nil
            status.stringValue = rows.isEmpty ? L10n.text("没有匹配轮次") : L10n.text("已显示 {0} / {1} 个轮次", rows.count, page.total)
            updateActions()
        }
    }
}
