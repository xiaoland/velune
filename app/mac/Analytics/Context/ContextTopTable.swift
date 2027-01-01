import AppKit
import VeluneBindings

@MainActor
class ContextTopTable: AnalyticsPage {
    private let titleText: String
    let filter: EvidenceFilter
    var sort: EvidenceSort
    let ranking = AnalyticsTable([
        .init(L10n.text("会话"), 192), .init(L10n.text("轮次"), 56, numeric: true), .init(L10n.text("峰值占用"), 86, numeric: true),
        .init(L10n.text("累计输入 Token"), 112, numeric: true), .init(L10n.text("Token（含缓存）"), 125, numeric: true),
    ], label: L10n.text("全区间会话排行"), multiple: true)
    private(set) var rows: [ObservedSessionRank] = []
    private var cursor: String?
    private lazy var more = Self.button(L10n.text("加载更多")) { [weak self] in self?.load(append: true) }
    private lazy var compare = Self.button(L10n.text("并排比较")) { [weak self] in self?.openComparison() }
    private lazy var details = Self.button(L10n.text("会话详情…")) { [weak self] in
        guard let self, selection.count == 1 else { return }
        openSession(ranking.table.selectedRow)
    }

    override var pageTitle: String { titleText }
    override var exportQuery: EvidenceQuery? {
        var filter = filter
        if let selected = selection.first, selection.count == 1 { filter.conversationId = selected.conversationId }
        return EvidenceQuery(scope: scope, kind: .turn, filter: filter, sort: sort)
    }
    override var exportScopeLabel: String { selection.count == 1 ? selection[0].label : pageTitle }

    private var selection: [ObservedSessionRank] {
        ranking.table.selectedRowIndexes.compactMap { rows.indices.contains($0) ? rows[$0] : nil }
    }

    override init(_ analytics: AnalyticsStore, scope: ObservedScope) {
        titleText = L10n.text("上下文")
        filter = .all
        sort = .peakContext
        super.init(analytics, scope: scope)
    }

    init(_ analytics: AnalyticsStore, scope: ObservedScope, filter: EvidenceFilter, title: String, initialSort: EvidenceSort) {
        titleText = title
        self.filter = filter
        sort = initialSort
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: filter.source == nil ? L10n.text("Velune 本地观测") : L10n.text("用量排行   {0} 至 {1}", AnalyticsFormat.day(scope.fromMs), AnalyticsFormat.day(scope.toMs - 1)))
        addSummary()
        let sorts = NSSegmentedControl(labels: [L10n.text("峰值占用"), L10n.text("累计输入"), L10n.text("Token（含缓存）")], trackingMode: .selectOne,
                                        target: self, action: #selector(changeSort(_:)))
        sorts.selectedSegment = sort == .totalTokens ? 2 : 0
        sorts.setAccessibilityLabel(L10n.text("排行排序"))
        let turns = Self.button(L10n.text("轮次排行")) { [weak self] in self?.openTurns() }
        add(Self.row([sorts, turns, details, compare]), fill: false)
        add(ranking.scroll)
        add(more, fill: false)
        add(status)
        ranking.preview = { [weak self] index in
            guard let self, rows.indices.contains(index) else { return }
            analytics.previewConversation?(rows[index].conversationId, ranking.table)
        }
        ranking.open = { [weak self] index in self?.openSession(index) }
        ranking.selectionChanged = { [weak self] in self?.updateSelection() }
        updateSelection()
        refresh()
    }

    func addSummary() {}

    @objc private func changeSort(_ button: NSSegmentedControl) {
        guard (0..<3).contains(button.selectedSegment) else { return }
        sort = [.peakContext, .inputTokens, .totalTokens][button.selectedSegment]
        load(append: false)
    }

    override func refresh() { load(append: false) }

    private func load(append: Bool) {
        status.isHidden = false
        let next = append ? cursor : nil
        let query = EvidenceQuery(scope: scope, kind: .session, filter: filter, sort: sort, cursor: next)
        if !append { more.isHidden = true }
        read(.evidence(query: query), more: more) { [weak self] result in
            guard let self, case .evidence(let page) = result else { return }
            rows = (append ? rows : []) + page.sessions
            cursor = page.nextCursor
            ranking.update(rows.map {
                [$0.label, AnalyticsFormat.number($0.turns), AnalyticsFormat.ratio($0.peakRatio),
                 AnalyticsFormat.tokens($0.inputTokens), AnalyticsFormat.tokens($0.totalTokens)]
            }, ids: rows.map(\.conversationId))
            more.isHidden = cursor == nil
            status.stringValue = rows.isEmpty ? L10n.text("这个范围内没有已关联的会话") : L10n.text("已显示 {0} / {1} 个会话", rows.count, page.total)
            updateSelection()
        }
    }

    private func updateSelection() {
        details.isEnabled = selection.count == 1
        details.toolTip = details.isEnabled ? nil : L10n.text("在排行中选择一个会话")
        compare.isEnabled = selection.count == 2
        compare.toolTip = compare.isEnabled ? nil : L10n.text("在排行中选择两个会话")
        updateActions()
    }

    func openSession(_ index: Int) {
        guard rows.indices.contains(index) else { return }
        if selection.count == 2 { openComparison(); return }
        push(SessionDetailController(analytics, scope: scope, filter: filter, session: rows[index]))
    }

    func openTurns() {
        push(TurnsTableController(analytics,
                                  query: EvidenceQuery(scope: scope, kind: .turn, filter: filter, sort: sort),
                                  label: pageTitle))
    }

    func openComparison() {
        let pair = selection
        guard pair.count == 2 else { return }
        push(SessionComparisonController(analytics, scope: scope, filter: filter, left: pair[0], right: pair[1]))
    }
}
