import AppKit
import VeluneBindings

@MainActor
final class TurnDetailController: AnalyticsPage {
    override var pageTitle: String { L10n.text("轮次详情") }
    override var exportQuery: EvidenceQuery? {
        guard let detail else { return nil }
        var selected = EvidenceFilter.all
        selected.turnId = turnID
        return EvidenceQuery(scope: .observation(at: detail.value.endedAtMs), kind: .turn, filter: selected)
    }

    let turnID: String
    private let identity = AnalyticsPage.label("")
    private let timings = AnalyticsPage.label("")
    private let toolTable = AnalyticsTable([.init(L10n.text("工具 / 事件"), 126), .init(L10n.text("状态"), 87),
                                            .init(L10n.text("输出字节"), 83, numeric: true), .init(L10n.text("稳定引用"), 145)], label: L10n.text("轮次工具调用"))
    private let requestTable = AnalyticsTable([.init(L10n.text("模型请求"), 120), .init(L10n.text("状态"), 108), .init(L10n.text("系统与工具"), 79, numeric: true),
                                               .init(L10n.text("当前输入"), 75, numeric: true), .init(L10n.text("历史"), 62, numeric: true),
                                               .init(L10n.text("工具结果"), 75, numeric: true)], label: L10n.text("轮次网关请求及载荷字节"))
    private(set) var detail: ObservedTurnDetail?

    init(_ analytics: AnalyticsStore, scope: ObservedScope, turnID: String) {
        self.turnID = turnID
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle)
        add(identity)
        add(timings)
        add(Self.label(L10n.text("工具调用与事件"), secondary: false))
        add(toolTable.scroll)
        add(Self.label(L10n.text("模型请求与网关载荷（UTF-8 字节）"), secondary: false))
        add(requestTable.scroll)
        add(status)
        toolTable.scroll.heightAnchor.constraint(equalTo: requestTable.scroll.heightAnchor).isActive = true
        requestTable.open = { [weak self] index in
            guard let self, let detail, detail.requests.indices.contains(index) else { return }
            push(RequestDetailController(analytics, scope: scope, requestID: detail.requests[index].value.requestId))
        }
        refresh()
    }

    override func refresh() {
        status.isHidden = false
        read(.turn(turnId: turnID)) { [weak self] result in
            guard let self, case .turn(let detail) = result else { return }
            guard let detail else { status.stringValue = L10n.text("未找到轮次记录"); return }
            self.detail = detail
            let turn = detail.value
            identity.stringValue = "\(turn.runtimeName) / \(turn.modelLabel ?? L10n.text("模型未知"))   \(AnalyticsFormat.time(turn.endedAtMs))"
            timings.stringValue = L10n.text("耗时 {0}    上下文占用 {1}    工具 {2}", AnalyticsFormat.ms(turn.wallDurationMs), AnalyticsFormat.ratio(turn.contextUtilizationRatio), turn.toolCallCount)
            if let tokens = turn.harnessContextTokens {
                timings.stringValue += L10n.text("    轮末上下文 {value} Token", AnalyticsFormat.tokens(tokens))
            }
            toolTable.update(detail.activities.map {
                [$0.event.label, $0.event.status, AnalyticsFormat.number($0.outputBytes), $0.event.referenceId ?? "—"]
            }, ids: detail.activities.map { String($0.event.seq) })
            requestTable.update(detail.requests.map {
                let p = $0.payload
                return [$0.value.providerModelId, AnalyticsFormat.requestStatus($0.value),
                        AnalyticsFormat.number(p?.systemToolBytes), AnalyticsFormat.number(p?.currentInputBytes),
                        AnalyticsFormat.number(p?.historyBytes), AnalyticsFormat.number(p?.toolResultBytes)]
            }, ids: detail.requests.map { $0.value.requestId })
            status.isHidden = true
            updateActions()
        }
    }
}
