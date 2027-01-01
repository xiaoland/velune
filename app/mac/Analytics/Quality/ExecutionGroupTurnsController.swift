import AppKit
import VeluneBindings

@MainActor
final class ExecutionGroupTurnsController: AnalyticsPage {
    override var pageTitle: String { L10n.text("执行轮次") }
    private var query: ExecutionAnalyticsQuery
    private let label: String
    private var turns: [ExecutionTurnSummary] = []
    private let table = AnalyticsTable([
        .init(L10n.text("时间"), 123), .init(L10n.text("代理 / 模型"), 154), .init(L10n.text("推理强度"), 95),
        .init(L10n.text("执行位置"), 96), .init(L10n.text("轮次耗时"), 96, numeric: true),
    ], label: L10n.text("分组执行轮次"))
    private lazy var more = Self.button(L10n.text("加载更多")) { [weak self] in
        guard let self else { return }
        query.turnLimit = min(500, query.turnLimit + 100)
        refresh()
    }

    init(_ analytics: AnalyticsStore, scope: ObservedScope, query: ExecutionAnalyticsQuery, label: String) {
        self.query = query
        self.query.turnLimit = 100
        self.label = label
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle, detail: label)
        add(table.scroll)
        add(more, fill: false)
        add(status)
        table.open = { [weak self] index in
            guard let self, turns.indices.contains(index) else { return }
            push(TurnDetailController(analytics, scope: scope, turnID: turns[index].turnId))
        }
        refresh()
    }

    override func refresh() {
        status.stringValue = L10n.text("正在读取…")
        more.isEnabled = false
        pageRead.load(query, using: analytics.executionReport) { [weak self] result in
            guard let self else { return }
            more.isEnabled = true
            switch result {
            case .failure(let error): status.stringValue = L10n.diagnostic(error.localizedDescription)
            case .success(let report):
                turns = report.turns
                table.update(turns.map { turn in
                    [AnalyticsFormat.time(turn.endedAtMs), "\(turn.runtimeName) / \(turn.modelLabel ?? "—")",
                     turn.effort ?? L10n.text("未指定"), AnalyticsFormat.executionLocation(turn.executionLocation), AnalyticsFormat.ms(turn.wallDurationMs)]
                }, ids: turns.map(\.turnId))
                let count = report.overview.turnCount
                more.isHidden = UInt64(turns.count) >= count || query.turnLimit >= 500
                status.stringValue = L10n.text("已显示 {0} / {1} 个轮次", turns.count, count)
            }
        }
    }
}
