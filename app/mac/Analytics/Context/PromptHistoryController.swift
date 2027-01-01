import AppKit
import VeluneBindings

@MainActor
final class PromptHistoryController: AnalyticsPage {
    override var pageTitle: String { L10n.text("请求轨迹") }
    private var report: HarnessPrompts
    private lazy var picker = ToolPicker([], selected: -1) { [weak self] in self?.render($0) }
    private let name: String
    private var selected = 0
    private let summary = AnalyticsPage.label("")
    private let readout = AnalyticsPage.label("")
    let chart = LineChartView(label: L10n.text("逐请求窗口占用"))
    let table = AnalyticsTable([
        .init(L10n.text("时间"), 138), .init(L10n.text("模型"), 83), .init(L10n.text("输入 Token"), 80, numeric: true),
        .init(L10n.text("占用"), 55, numeric: true), .init(L10n.text("缓存读"), 74, numeric: true), .init(L10n.text("变化"), 80, numeric: true),
    ], label: L10n.text("会话请求轨迹"))

    init(_ analytics: AnalyticsStore, scope: ObservedScope, report: HarnessPrompts, name: String) {
        self.report = report
        self.name = name
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading(L10n.text("{value} 的请求轨迹", name))
        picker.setAccessibilityLabel(L10n.text("选择会话"))
        picker.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        add(picker)
        add(summary)
        chart.referenceLines = [0.85]
        add(chart)
        chart.heightAnchor.constraint(equalToConstant: 114).isActive = true
        chart.onReadout = { [weak self] in self?.readout.stringValue = $0 }
        chart.onDrill = { [weak self] in self?.open($0.id) }
        chart.onPin = { [weak self] index in
            guard let self, table.table.selectedRow != index else { return }
            table.table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            table.table.scrollRowToVisible(index)
        }
        let inspect = Self.button(L10n.text("查看请求…")) { [weak self] in
            guard let self else { return }
            showPoint(table.table.selectedRow)
        }
        add(Self.row([readout, NSView(), inspect]))
        add(table.scroll)
        table.open = { [weak self] in self?.showPoint($0) }
        table.selectionChanged = { [weak self, weak inspect] in
            guard let self else { return }
            let index = table.table.selectedRow
            inspect?.isEnabled = index >= 0
            if index >= 0 && index != chart.pinnedIndex { chart.pin(index) }
        }
        add(status)
        status.isHidden = true
        loadSessions(selected: 0)
    }

    override func refresh() {
        status.isHidden = false
        read(.harnesses(scope: scope)) { [weak self] result in
            guard let self, case .harnesses(let comparison) = result else { return }
            guard let updated = comparison.profiles.first?.prompts, !updated.history.isEmpty else {
                status.stringValue = L10n.text("没有新的会话记录，仍显示上次读取的轨迹。")
                return
            }
            status.isHidden = true
            let id = report.history[selected].conversationId
            report = updated
            loadSessions(selected: report.history.firstIndex { $0.conversationId == id } ?? 0)
        }
    }

    private func loadSessions(selected: Int) {
        let titles = report.history.map { session in
            let last = session.points.last
            let recent = last.map { AnalyticsFormat.time($0.timeMs) + "  " + $0.model } ?? ""
            let volume = L10n.text("{value} 次请求", String(session.requests))
            let peak = L10n.text("峰值") + " " + AnalyticsFormat.tokens(session.peak)
            return [recent, volume, peak, session.conversationId].joined(separator: "　")
        }
        picker.replace(titles, selected: selected)
        render(selected)
    }

    private func render(_ index: Int) {
        guard report.history.indices.contains(index) else { return }
        selected = index
        let session = report.history[index]
        let points = session.points
        let first = Int(session.requests) - points.count + 1
        let peak = L10n.text("峰值 {0} / {1} Token", AnalyticsFormat.tokens(session.peak), AnalyticsFormat.tokens(session.window))
        var notes = [peak, L10n.text("推断压缩 {value} 次", String(session.compacts)), L10n.text("虚线为 85% 占用")]
        if report.sessions > UInt64(report.history.count) { notes.append(L10n.text("最近 {value} 个会话", String(report.history.count))) }
        if first > 1 { notes.append(L10n.text("最近 {value} 次请求", String(points.count))) }
        summary.stringValue = notes.joined(separator: "    ")
        var rows: [[String]] = []
        let samples = points.enumerated().map { i, p in
            let ratio = Double(p.tokens) / Double(p.window)
            let size = AnalyticsFormat.tokens(p.tokens)
            let input = p.counted ? size : L10n.text("约 {value}", size)
            var change = "—"
            if p.compact {
                change = L10n.text("推断压缩")
            } else if i > 0 {
                let previous = points[i - 1].tokens
                change = (p.tokens >= previous ? "+" : "−") + AnalyticsFormat.tokens(max(p.tokens, previous) - min(p.tokens, previous))
            }
            rows.append([AnalyticsFormat.time(p.timeMs), p.model, input, AnalyticsFormat.ratio(ratio),
                         AnalyticsFormat.tokens(p.cacheRead), change])
            let limit = AnalyticsFormat.tokens(p.window)
            let window = p.assumedWindow ? L10n.text("假定 {value}", limit) : limit
            return AnalyticsChartPoint(id: p.requestId, label: String(first + i), values: [ratio],
                                       detail: L10n.text("输入 {0} / {1}   占用 {2}   {3}", input, window, AnalyticsFormat.ratio(ratio), change),
                                       marked: p.compact)
        }
        chart.setPoints(samples)
        table.update(rows, ids: points.map(\.requestId))
        if !samples.isEmpty { chart.pin(chart.pinnedIndex ?? (samples.count - 1)) }
    }

    private func showPoint(_ index: Int) {
        let points = report.history[selected].points
        if points.indices.contains(index) { open(points[index].requestId) }
    }

    private func open(_ id: String) {
        push(RequestDetailController(analytics, scope: scope, requestID: id))
    }
}
