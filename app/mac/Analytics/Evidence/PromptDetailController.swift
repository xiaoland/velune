import AppKit
import VeluneBindings

@MainActor
final class PromptDetailController: AnalyticsPage {
    private let request: AnalyticsRequest
    private let prompt: PromptBreakdown
    override var pageTitle: String { L10n.text("提示词构成") }
    let items = AnalyticsTable([
        .init(L10n.text("类别"), 80), .init(L10n.text("内容"), 110), .init(L10n.text("片段"), 55, numeric: true),
        .init(L10n.text("Token 估算"), 93, numeric: true), .init(L10n.text("输入占比"), 79, numeric: true), .init(L10n.text("最大单段"), 84, numeric: true),
    ], label: L10n.text("输入分类和片段大小"))

    init(_ analytics: AnalyticsStore, scope: ObservedScope, request: AnalyticsRequest, prompt: PromptBreakdown) {
        self.request = request
        self.prompt = prompt
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        let title = ToolUI.heading(L10n.text("{value} 的提示词构成", request.providerModelId))
        title.font = .systemFont(ofSize: 18, weight: .semibold)
        title.toolTip = title.stringValue
        add(Self.row([title, NSView(), Self.label(AnalyticsFormat.time(request.startedAtMs))]))
        let count = prompt.counted ? L10n.text("输入计量") : L10n.text("输入估算")
        let window = prompt.assumedWindow ? L10n.text("假定窗口") : L10n.text("窗口")
        let free = prompt.window > prompt.tokens ? prompt.window - prompt.tokens : 0
        add(Self.label(L10n.text("{0} {1} Token    {2} {3}    占用 {4}    剩余 {5}",
                                 count, AnalyticsFormat.tokens(prompt.tokens), window, AnalyticsFormat.tokens(prompt.window),
                                 AnalyticsFormat.ratio(prompt.tokens, prompt.window), AnalyticsFormat.tokens(free)), secondary: false))
        add(HarnessPayloadView.composition(prompt.parts))
        var rows: [[String]] = []
        for part in prompt.parts {
            let category = PromptSummary.name(part.kind)
            if part.items.isEmpty {
                rows.append([category, L10n.text("未归类差额"), "—", AnalyticsFormat.tokens(part.tokens), AnalyticsFormat.ratio(part.tokens, prompt.tokens), "—"])
            }
            for item in part.items {
                rows.append([category, PromptSummary.name(item.kind), item.count.formatted(), AnalyticsFormat.tokens(item.tokens),
                             AnalyticsFormat.ratio(item.tokens, prompt.tokens), AnalyticsFormat.tokens(item.largest)])
            }
        }
        items.update(rows)
        add(items.scroll)
        let note = prompt.counted ? L10n.text("分项为估算，合计与提供商报告一致。") : L10n.text("提供商未报告输入，合计与占比均为估算。")
        add(Self.label(L10n.text("{value}仅保留分类与大小，不保存正文、路径或参数。", note)))
    }
}
