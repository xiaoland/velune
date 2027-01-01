import AppKit
import VeluneBindings

@MainActor
final class RequestDetailController: AnalyticsPage {
    override var pageTitle: String { L10n.text("请求详情") }
    override var exportScopeLabel: String { detail?.request.value.providerModelId ?? pageTitle }
    override var exportQuery: EvidenceQuery? {
        var filter = EvidenceFilter.all
        filter.requestId = requestID
        guard let row = detail?.request.value else {
            return EvidenceQuery(scope: scope, kind: .request, filter: filter)
        }
        return EvidenceQuery(scope: .observation(at: row.terminalAtMs), kind: .request, filter: filter)
    }
    let requestID: String
    private(set) var detail: ObservedRequestDetail?
    private let summary = AnalyticsPage.label("")
    private let metrics = AnalyticsPage.label("")
    private let tokens = AnalyticsPage.label("")
    private lazy var inspect = Self.button(L10n.text("提示词构成…")) { [weak self] in
        guard let self, let detail, let prompt = detail.prompt else { return }
        push(PromptDetailController(analytics, scope: scope, request: detail.request.value, prompt: prompt))
    }
    private let rates = AnalyticsPage.label("")
    private let payload = AnalyticsPage.label("")
    private let chain = AnalyticsTable([.init(L10n.text("提供商 / 模型"), 163), .init(L10n.text("尝试"), 62, numeric: true), .init(L10n.text("状态"), 110),
                                        .init(L10n.text("耗时"), 79, numeric: true), .init("TTFT", 79, numeric: true)], label: L10n.text("完整重试链"))
    private lazy var turn = Self.button(L10n.text("查看关联轮次")) { [weak self] in self?.openTurn() }

    init(_ analytics: AnalyticsStore, scope: ObservedScope, requestID: String) {
        self.requestID = requestID
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(pageTitle)
        add(summary)
        add(metrics)
        add(tokens)
        add(rates)
        add(payload)
        add(Self.row([Self.label(L10n.text("重试链"), secondary: false), turn, inspect]), fill: false)
        add(chain.scroll)
        add(status)
        inspect.isEnabled = false
        turn.isEnabled = false
        turn.toolTip = L10n.text("正在检查轮次关联")
        chain.open = { [weak self] index in
            guard let self, let detail, detail.retryChain.indices.contains(index) else { return }
            let id = detail.retryChain[index].value.requestId
            if id != requestID { push(RequestDetailController(analytics, scope: scope, requestID: id)) }
        }
        refresh()
    }

    override func refresh() {
        status.isHidden = false
        read(.request(requestId: requestID)) { [weak self] result in
            guard let self, case .request(let detail) = result else { return }
            guard let detail else { status.stringValue = L10n.text("未找到请求记录"); return }
            self.detail = detail
            let row = detail.request.value
            summary.stringValue = "\(row.providerName) / \(row.providerModelId)    \(AnalyticsFormat.requestStatus(row))"
            metrics.stringValue = L10n.text("输入 {0} Token    耗时 {1}    首输出 {2}    缓存读占比 {3}", AnalyticsFormat.tokens(row.inputTokens), AnalyticsFormat.ms(row.elapsedMs), AnalyticsFormat.ms(row.firstOutputMs), AnalyticsFormat.ratio(detail.request.cacheReadRatio))
            inspect.isEnabled = detail.prompt != nil
            inspect.toolTip = inspect.isEnabled ? L10n.text("查看输入占比、窗口余量和最大片段") : L10n.text("此请求未记录提示词分类")
            let read = row.cacheReadInputTokens ?? row.cachedInputTokens
            tokens.stringValue = L10n.text("输出 {0}    推理 {1}    缓存读 {2}    缓存写 {3}",
                                          AnalyticsFormat.tokens(row.outputTokens), AnalyticsFormat.tokens(row.reasoningOutputTokens),
                                          AnalyticsFormat.tokens(read), AnalyticsFormat.tokens(row.cacheCreationInputTokens))
            if let cost = detail.request.cost { tokens.stringValue += L10n.text("    估算 {value}", AnalyticsFormat.costs([cost])) }
            rates.stringValue = L10n.text("有效输出速率（含等待）{0} Token/s    纯生成速率 {1} Token/s", AnalyticsFormat.rate(row.outputTokensPerSecond), AnalyticsFormat.rate(row.generationTokensPerSecond))
            if let p = detail.request.payload {
                payload.stringValue = L10n.text("载荷字节  系统与工具 {0}    当前输入 {1}    历史 {2}    工具结果 {3}", p.systemToolBytes, p.currentInputBytes, p.historyBytes, p.toolResultBytes)
            } else {
                payload.stringValue = L10n.text("此请求没有载荷拆解记录")
            }
            chain.update(detail.retryChain.map {
                let r = $0.value
                return ["\(r.providerName) / \(r.providerModelId)", String(r.attemptIndex), AnalyticsFormat.requestStatus(r),
                        AnalyticsFormat.ms(r.elapsedMs), AnalyticsFormat.ms(r.firstOutputMs)]
            }, ids: detail.retryChain.map { $0.value.requestId })
            if let i = detail.retryChain.firstIndex(where: { $0.value.requestId == self.requestID }) {
                chain.table.selectRowIndexes(IndexSet(integer: i), byExtendingSelection: false)
            }
            turn.isEnabled = detail.linkedTurnId != nil
            turn.toolTip = turn.isEnabled ? nil : L10n.text("此请求没有关联轮次")
            status.isHidden = true
            updateActions()
        }
    }

    func openTurn() {
        guard let id = detail?.linkedTurnId else { return }
        push(TurnDetailController(analytics, scope: scope, turnID: id))
    }
}
