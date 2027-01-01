import AppKit
import VeluneBindings

@MainActor
final class SessionDetailController: AnalyticsPage {
    let rank: ObservedSessionRank
    private var filter: EvidenceFilter
    private let compact: Bool
    let chart = LineChartView(label: L10n.text("逐轮上下文占用"))
    var chartUpdated: (() -> Void)?
    private let summary = AnalyticsPage.label("")
    private let readout = AnalyticsPage.label("")
    let turns = AnalyticsTable([.init(L10n.text("轮次"), 65), .init(L10n.text("占用"), 58, numeric: true),
                                        .init(L10n.text("缓存读"), 65, numeric: true), .init(L10n.text("事件"), 68)], label: L10n.text("逐轮上下文数据"))
    private var session: ObservedSession?

    override var pageTitle: String { L10n.text("会话详情") }
    override var exportScopeLabel: String { rank.label }
    override var exportQuery: EvidenceQuery? {
        EvidenceQuery(scope: scope, kind: .turn, filter: filter, sort: .recent)
    }

    init(_ analytics: AnalyticsStore, scope: ObservedScope, filter: EvidenceFilter, session: ObservedSessionRank, compact: Bool = false) {
        rank = session
        var filter = filter
        filter.conversationId = session.conversationId
        self.filter = filter
        self.compact = compact
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(rank.label)
        add(summary)
        add(chart)
        chart.heightAnchor.constraint(equalToConstant: compact ? 138 : 172).isActive = true
        chart.onReadout = { [weak self] in self?.readout.stringValue = $0 }
        chart.onDrill = { [weak self] in self?.openTurn($0.id) }
        add(readout)
        let peak = Self.button(L10n.text("查看峰值轮次")) { [weak self] in
            guard let self, let id = rank.peakTurnId else { return }
            openTurn(id)
        }
        peak.isEnabled = rank.peakTurnId != nil
        peak.toolTip = peak.isEnabled ? nil : L10n.text("该范围内没有占用率样本")
        let trajectory = Self.button(L10n.text("导出会话轨迹…")) { [weak self] in self?.openTrajectory() }
        trajectory.isHidden = compact
        var actions = compact ? [peak] : [peak, trajectory]
        if !compact, filter.source == .gateway {
            actions.append(Self.button(L10n.text("查看请求")) { [weak self] in
                guard let self else { return }
                push(RequestsTableController(analytics, query: EvidenceQuery(scope: scope, kind: .request, filter: filter, sort: .latency), label: rank.label))
            })
        }
        add(Self.row(actions), fill: false)
        add(turns.scroll)
        add(status)
        turns.open = { [weak self] index in
            guard let self, let session, session.points.indices.contains(index) else { return }
            openTurn(session.points[index].value.turnId)
        }
        refresh()
    }

    override func refresh() {
        status.isHidden = false
        read(.session(scope: scope, filter: filter, conversationId: rank.conversationId)) { [weak self] result in
            guard let self, case .session(let session) = result else { return }
            guard let session else { status.stringValue = L10n.text("该范围内没有会话观测"); return }
            self.session = session
            render(session)
            status.isHidden = true
        }
    }

    private func render(_ session: ObservedSession) {
        let first = session.points.first?.value.contextUtilizationRatio
        let peak = session.rank.peakRatio
        let growth = first.flatMap { first in peak.map { $0 - first } }
        let firstName = session.firstObservedInRange ? L10n.text("首个观测轮次") : L10n.text("区间首轮")
        let growthText = growth.map { L10n.text("{value} 个百分点", AnalyticsFormat.decimal($0 * 100)) } ?? "—"
        summary.stringValue = L10n.text("{0} {1}    峰值 {2}    增长 {3}", firstName, AnalyticsFormat.ratio(first), AnalyticsFormat.ratio(peak), growthText)
        var previousCache: Double?
        var previousSegment: String?
        chart.setPoints(session.points.enumerated().map { index, point in
            let row = point.value
            let delta = previousSegment == point.segmentKey ? previousCache.flatMap { old in row.cacheHitRatio.map { $0 - old } } : nil
            previousCache = row.cacheHitRatio
            previousSegment = point.segmentKey
            let changes = delta.map { L10n.text("，缓存读变化 {value}", AnalyticsFormat.ratio($0)) } ?? ""
            let detail = L10n.text("占用 {0}，缓存读 {1}{2}", AnalyticsFormat.ratio(row.contextUtilizationRatio), AnalyticsFormat.ratio(row.cacheHitRatio), changes) + event(row)
            return AnalyticsChartPoint(id: row.turnId, label: String(index + 1), values: [row.contextUtilizationRatio],
                                       detail: detail, segment: point.segmentKey, marked: row.compactionCount > 0 || row.cacheColdReload)
        })
        chartUpdated?()
        turns.update(session.points.enumerated().map { index, point in
            let row = point.value
            return [String(index + 1), AnalyticsFormat.ratio(row.contextUtilizationRatio),
                    AnalyticsFormat.ratio(row.cacheHitRatio), event(row, leadingSeparator: false)]
        }, ids: session.points.map { $0.value.turnId })
    }

    private func event(_ row: SessionTurnPoint, leadingSeparator: Bool = true) -> String {
        let parts = [row.compactionCount > 0 ? L10n.text("压缩") : nil, row.cacheColdReload ? L10n.text("冷重载") : nil].compactMap { $0 }
        return parts.isEmpty ? (leadingSeparator ? "" : "—") : (leadingSeparator ? L10n.text("，") : "") + parts.joined(separator: L10n.text("，"))
    }

    func openTurn(_ id: String) {
        push(TurnDetailController(analytics, scope: scope, turnID: id))
    }

    private func openTrajectory() {
        guard let runtimeID = session?.points.last?.value.runtimeId else {
            status.stringValue = L10n.text("当前会话没有可导出的原生轨迹")
            status.isHidden = false
            return
        }
        push(ExportController(analytics, scope: scope, runtimeID: runtimeID, conversationID: rank.conversationId, label: rank.label))
    }
}
