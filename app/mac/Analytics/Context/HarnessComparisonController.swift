import AppKit
import VeluneBindings

@MainActor
final class HarnessComparisonController: AnalyticsPage {
    override var pageTitle: String { L10n.text("Harness 对比") }
    private let list = ToolUI.column([], spacing: 14)
    private(set) var profiles: [HarnessProfile] = []
    private var loadedNote = ""

    override func viewDidLoad() {
        super.viewDidLoad()
        let period = L10n.text("{0} 至 {1}", AnalyticsFormat.day(scope.fromMs), AnalyticsFormat.day(scope.toMs - 1))
        add(Self.label(period + "    " + L10n.text("起步为系统、工具、技能和记忆合计。增长取同会话相邻请求的正增量。")))
        let scroll = ToolUI.scroll(list)
        scroll.autohidesScrollers = true
        add(scroll)
        add(status)
        refresh()
    }

    override func refresh() {
        status.isHidden = false
        read(.harnesses(scope: scope)) { [weak self] result in
            guard let self, case .harnesses(let report) = result else { return }
            profiles = report.profiles
            list.arrangedSubviews.forEach { $0.removeFromSuperview() }
            let names = Dictionary(grouping: profiles, by: \.name)
            for (index, profile) in profiles.enumerated() {
                if index > 0 {
                    let line = NSBox()
                    line.boxType = .separator
                    append(line)
                }
                let title = profile.name.isEmpty ? profile.harnessId : profile.name
                let distinct = profile.name.isEmpty || names[profile.name]?.count == 1 ? title : L10n.text("{0}（{1}）", title, profile.harnessId)
                append(header(profile, title: distinct))
                if let prompts = profile.prompts {
                    let history = Self.button(L10n.text("请求轨迹…")) { [weak self] in
                        guard let self else { return }
                        var selected = scope
                        selected.runtimeId = profile.harnessId
                        push(PromptHistoryController(analytics, scope: selected, report: prompts, name: title))
                    }
                    history.isEnabled = !prompts.history.isEmpty
                    history.toolTip = history.isEnabled ? L10n.text("逐次查看会话输入和压缩迹象") : L10n.text("没有可关联到会话的请求")
                    let latest = Self.button(L10n.text("最近提示词…")) { [weak self] in self?.openPrompt(prompts.latestId) }
                    latest.isEnabled = prompts.splitSamples > 0
                    latest.toolTip = latest.isEnabled ? L10n.text("查看最近一次有效请求的输入构成") : L10n.text("此期间的请求未记录提示词分类")
                    append(PromptSummary.view(prompts, history: history, latest: latest))
                }
                append(HarnessMetrics.view(profile))
                if profile.gateway.requestCount > 0 { append(HarnessPayloadView.summary(profile)) }
            }
            var notes: [String] = []
            if profiles.isEmpty { notes.append(L10n.text("该范围内没有可对比的 Harness 记录。")) }
            if report.unassignedRequests > 0 { notes.append(L10n.text("{value} 次网关请求缺少 Harness 标识，未计入对比。", report.unassignedRequests)) }
            loadedNote = notes.joined(separator: " ")
            status.stringValue = loadedNote
            status.isHidden = loadedNote.isEmpty
        }
    }

    private func append(_ view: NSView) {
        list.addArrangedSubview(view)
        ToolUI.width(view, in: list)
    }

    private func header(_ profile: HarnessProfile, title: String) -> NSView {
        let name = ToolUI.heading(title)
        name.font = .systemFont(ofSize: 16, weight: .semibold)
        var actions: [NSView] = [name, NSView()]
        if let id = profile.latestRequestId {
            actions.append(Self.button(L10n.text("最新请求…")) { [weak self] in self?.openRequest(id) })
        }
        if profile.gateway.requestCount > 0 {
            let peak = Self.button(L10n.text("峰值请求…")) { [weak self, id = profile.requestInput.peakId] in
                if let id { self?.openRequest(id) }
            }
            peak.isEnabled = profile.requestInput.peakId != nil
            peak.toolTip = peak.isEnabled ? L10n.text("查看输入 Token 最多的请求") : L10n.text("没有请求报告输入 Token")
            actions.append(peak)
        }
        if profile.turns > 0 {
            let peak = Self.button(L10n.text("峰值轮次…")) { [weak self, id = profile.turnContext.peakId] in
                guard let self, let id else { return }
                push(TurnDetailController(analytics, scope: scope, turnID: id))
            }
            peak.isEnabled = profile.turnContext.peakId != nil
            peak.toolTip = peak.isEnabled ? L10n.text("查看轮末上下文最大的轮次") : L10n.text("Harness 未报告轮末上下文")
            actions.append(peak)
            actions.append(Self.button(L10n.text("会话…")) { [weak self] in
                guard let self else { return }
                var selected = scope
                selected.runtimeId = profile.harnessId
                var filter = EvidenceFilter.all
                filter.source = .harness
                push(ContextTopTable(analytics, scope: selected, filter: filter, title: title, initialSort: .peakContext))
            })
        }
        let bar = Self.row(actions)
        let models = profile.models.joined(separator: L10n.text("、"))
        name.toolTip = [title, profile.kind, profile.harnessId, models].joined(separator: L10n.text("，"))
        let subtitle = ToolUI.label(HarnessMetrics.activity(profile), secondary: true, lines: 0)
        subtitle.toolTip = subtitle.stringValue
        let column = ToolUI.column([bar, subtitle], spacing: 4)
        if !models.isEmpty && profile.prompts == nil {
            let label = ToolUI.label(models, secondary: true)
            label.toolTip = models
            column.addArrangedSubview(label)
        }
        for item in column.arrangedSubviews { ToolUI.width(item, in: column) }
        return column
    }

    private func openPrompt(_ id: String) {
        status.isHidden = false
        read(.request(requestId: id)) { [weak self] result in
            guard let self else { return }
            guard case .request(let detail?) = result, let prompt = detail.prompt else {
                status.stringValue = L10n.text("最近一次有效请求未记录提示词分类。")
                return
            }
            status.stringValue = loadedNote
            status.isHidden = loadedNote.isEmpty
            push(PromptDetailController(analytics, scope: scope, request: detail.request.value, prompt: prompt))
        }
    }

    private func openRequest(_ id: String) {
        push(RequestDetailController(analytics, scope: scope, requestID: id))
    }
}
