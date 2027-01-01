import AppKit
import VeluneBindings

/// A series retained in quota history: a window's used share, or an amount.
enum QuotaMetric: Hashable, Sendable {
    case window(id: String, modelIDs: [String]?)
    case balance(id: String, unit: String)
    var title: String {
        switch self {
        case .window(let id, let models):
            let name = QuotaPresentation.windowName(id)
            guard let models, !models.isEmpty else { return name }
            return L10n.text("{0}（仅 {1}）", name, models.joined(separator: L10n.text("、")))
        case .balance(let id, let unit): return L10n.text(quotaBalanceName(id: id, unit: unit))
        }
    }
}
/// One successful observation the core retained.
struct QuotaHistorySample: Sendable, Equatable {
    var observedAt: Date
    var available: Bool?
    var values: [QuotaMetric: Double]
}

private enum QuotaHistoryRange: String, CaseIterable, Identifiable {
    case day, week, month
    var id: String { rawValue }
    var label: String { switch self { case .day: L10n.text("24 小时"); case .week: L10n.text("7 天"); case .month: L10n.text("30 天") } }
    var duration: TimeInterval { switch self { case .day: 86_400; case .week: 7 * 86_400; case .month: 30 * 86_400 } }
}

/// Bins are anchored to the read interval. Missing intervals stay empty.
enum QuotaHistorySeries {
    static let bucketCount = 96

    struct Bucket {
        let start: Date
        var observation: Observation?
    }

    struct Observation {
        var latest: Double
        var latestAt: Date
        var low: Double
        var high: Double
        var count: Int
    }

    static func buckets(samples: [QuotaHistorySample], metric: QuotaMetric, duration: TimeInterval,
                        end: Date, remaining: Bool) -> [Bucket] {
        let start = end.addingTimeInterval(-duration)
        let width = duration / Double(bucketCount)
        var buckets = (0..<bucketCount).map { Bucket(start: start.addingTimeInterval(Double($0) * width)) }
        for sample in samples where sample.observedAt >= start && sample.observedAt <= end {
            guard let raw = sample.values[metric], raw.isFinite else { continue }
            let value: Double
            if case .window = metric, remaining { value = 100 - min(max(raw, 0), 100) } else { value = raw }
            let index = min(bucketCount - 1, Int(sample.observedAt.timeIntervalSince(start) / width))
            if var observed = buckets[index].observation {
                if sample.observedAt >= observed.latestAt {
                    observed.latest = value
                    observed.latestAt = sample.observedAt
                }
                observed.low = min(observed.low, value)
                observed.high = max(observed.high, value)
                observed.count += 1
                buckets[index].observation = observed
            } else {
                buckets[index].observation = Observation(latest: value, latestAt: sample.observedAt, low: value, high: value, count: 1)
            }
        }
        return buckets
    }

    static func points(samples: [QuotaHistorySample], metric: QuotaMetric, duration: TimeInterval,
                       end: Date, remaining: Bool) -> [AnalyticsChartPoint] {
        points(buckets(samples: samples, metric: metric, duration: duration, end: end, remaining: remaining),
            metric: metric, duration: duration, remaining: remaining)
    }

    static func points(_ buckets: [Bucket], metric: QuotaMetric, duration: TimeInterval, remaining: Bool) -> [AnalyticsChartPoint] {
        buckets.map { bucket in
            let label = duration <= 86_400 ? bucket.start.formatted(date: .omitted, time: .shortened)
                : bucket.start.formatted(.dateTime.month(.defaultDigits).day())
            let detail = bucket.observation.map { observed in
                let latest = format(observed.latest, metric: metric, remaining: remaining)
                let low = format(observed.low, metric: metric, remaining: remaining)
                let high = format(observed.high, metric: metric, remaining: remaining)
                let time = observed.latestAt.formatted(date: .abbreviated, time: .standard)
                return L10n.text("{0}，观测于 {1}；{2} 次观测，最低 {3}，最高 {4}", latest, time, observed.count, low, high)
            } ?? L10n.text("无观测")
            return AnalyticsChartPoint(id: String(bucket.start.timeIntervalSince1970), label: label,
                                       values: [bucket.observation?.latest], detail: detail)
        }
    }

    static func format(_ value: Double, metric: QuotaMetric, remaining: Bool) -> String {
        let exact = String(value)
        let text = exact.hasSuffix(".0") ? String(exact.dropLast(2)) : exact
        switch metric {
        case .window: return remaining ? L10n.text("剩余 {value}%", text) : L10n.text("已用 {value}%", text)
        case .balance(_, let unit): return "\(text) \(unit)"
        }
    }
}

@MainActor final class QuotaHistoryController: NSViewController {
    private let store: DeviceStore
    private let providerID: String
    private let close: () -> Void
    private var range: QuotaHistoryRange = .day
    private var observations: [QuotaHistorySample]?
    private var resultIdentity: ProviderReportReadIdentity?
    private var failure: String?
    private var metric: QuotaMetric?
    private let loadFeedback = ReloadFeedback()
    private var loadToken: UUID?
    private var intervalEnd = Date()
    private var lastObservation: Date?
    private let chart = BarChartView(label: L10n.text("额度历史图"))
    private let body = NSView()
    private lazy var observation = ToolObservation { [weak self] in self?.refreshIfChanged() }
    private var usageDisplay: UsageDisplay?

    init(store: DeviceStore, providerID: String, metric: QuotaMetric? = nil, dismiss: @escaping () -> Void) {
        self.store = store
        self.providerID = providerID
        self.metric = metric
        close = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = body
        chart.setAccessibilityHelp(L10n.text("使用方向键选择时段，查看额度观测。"))
        chart.heightAnchor.constraint(equalToConstant: 210).isActive = true
        observation.watch(store)
        load()
    }

    private var provider: ProviderSummary? { store.providers.first { $0.id == providerID } }
    private var usesAntigravity: Bool { provider?.authenticationSource == .antigravityCli }
    private var quota: QuotaObservation? { store.providerQuotas[providerID] }
    private var identity: ProviderReportReadIdentity { ProviderReportReadIdentity(store: store, providerID: providerID) }
    private var remaining: Bool { store.usageDisplay == .remaining }
    private var metrics: [QuotaMetric] {
        var result: [QuotaMetric] = (quota?.windows ?? []).map { .window(id: $0.id, modelIDs: $0.modelIds) }
        result += (quota?.balances ?? []).map { .balance(id: $0.id, unit: $0.unit) }
        for sample in observations ?? [] {
            for key in sample.values.keys.sorted(by: { $0.title < $1.title }) where !result.contains(key) {
                result.append(key)
            }
        }
        return result
    }

    private func refreshIfChanged() {
        if resultIdentity != identity {
            metric = nil
            observations = nil
            load()
        } else if lastObservation != quota?.observedAt {
            load()
        } else if usageDisplay != store.usageDisplay {
            render()
        }
    }

    private func render() {
        usageDisplay = store.usageDisplay
        let form = SettingsFormView()
        form.section(provider.map { L10n.text("额度历史（{value}）", $0.name) } ?? L10n.text("额度历史"))
        let metrics = self.metrics
        let current = metric.flatMap { metrics.contains($0) ? $0 : nil } ?? metrics.first
        let ranges = Array(QuotaHistoryRange.allCases)
        let rangeControl = ToolPicker(ranges.map(\.label), selected: ranges.firstIndex(of: range) ?? 0) { [weak self] index in
            guard let self else { return }
            range = ranges[index]
            observations = nil
            load()
        }
        form.row(L10n.text("范围"), rangeControl)
        if !metrics.isEmpty {
            let options = ToolPicker(metrics.map(\.title), selected: current.flatMap { metrics.firstIndex(of: $0) } ?? 0) { [weak self] index in
                self?.metric = metrics[index]
                self?.render()
            }
            options.setAccessibilityIdentifier("provider-quota-metric")
            form.row(L10n.text("项目"), options)
        }
        if let failure { form.note(failure) }
        if let current, let observations {
            appendChart(to: form, metric: current, samples: observations)
        } else if let observations, observations.isEmpty {
            form.note(quota?.freshness == .unsupported ? L10n.text("这个提供商不报告额度。") : L10n.text("还没有记录到额度。"))
        } else if failure == nil {
            form.note(L10n.text("正在读取额度历史…"))
        }
        form.note(usesAntigravity
            ? L10n.text("按执行目标保留最近 30 天的观测。空白时段表示没有观测。在 agy 中换号后可清除旧历史。")
            : L10n.text("保留最近 30 天 Velune 读取到的额度。空白时段表示没有观测。更换认证后开始新的记录。"))
        let clear = ToolButton(L10n.text("清除历史…")) { [weak self] in self?.confirmClear() }
        ProviderSettingsLayout.disabled(clear, when: observations?.isEmpty == false ? nil : L10n.text("没有历史可清除。"))
        let refresh = ToolButton(failure == nil ? L10n.text("刷新") : L10n.text("重试")) { [weak self] in self?.load(manual: true) }
        refresh.observeFeedback(loadFeedback)
        ProviderSettingsLayout.disabled(refresh, when: loadToken == nil ? nil : L10n.text("正在读取额度历史。"))
        let done = ToolButton(L10n.text("完成"), key: "\r") { [weak self] in self?.close() }
        let page = ProviderSettingsLayout.page(SettingsControls.scroll(form, inset: 6), footer: ToolUI.row(clear, NSView(), refresh, done))
        body.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(page, in: body)
    }

    private func appendChart(to form: SettingsFormView, metric: QuotaMetric, samples: [QuotaHistorySample]) {
        let buckets = QuotaHistorySeries.buckets(samples: samples, metric: metric, duration: range.duration, end: intervalEnd, remaining: remaining)
        let observed = buckets.compactMap(\.observation)
        guard let last = observed.last else { form.note(L10n.text("所选时间范围内没有观测。")); return }
        switch metric {
        case .window:
            chart.fixedYDomain = 0...100
            chart.formatAxis = { "\(Int($0))%" }
        case .balance:
            chart.fixedYDomain = 0...max(1, (observed.map(\.high).max() ?? 0) * 1.1)
            chart.formatAxis = { $0.formatted(.number.notation(.compactName)) }
        }
        let readout = ToolUI.label("", secondary: true, lines: 0)
        chart.onReadout = { [weak readout] text in readout?.stringValue = text }
        chart.setPoints(QuotaHistorySeries.points(buckets, metric: metric, duration: range.duration, remaining: remaining))
        form.add(chart)
        form.add(readout)
        let format: (Double) -> String = { QuotaHistorySeries.format($0, metric: metric, remaining: self.remaining) }
        form.row(L10n.text("最近一次"), ToolUI.label(L10n.text("{0}，{1}", format(last.latest), last.latestAt.formatted(date: .abbreviated, time: .standard)), lines: 0))
        if let low = observed.map(\.low).min(), let high = observed.map(\.high).max() {
            form.row(L10n.text("观测范围"), ToolUI.label(L10n.text("{0} 至 {1}", format(low), format(high))))
        }
        form.row(L10n.text("观测次数"), ToolUI.label(String(observed.reduce(0) { $0 + $1.count })))
        if case .window(let id, let models) = metric,
           let reset = quota?.windows.first(where: { $0.id == id && $0.modelIds == models })?.resetsAt, reset > Date() {
            form.row(L10n.text("下次重置"), ToolUI.label(reset.formatted(.relative(presentation: .named))))
        }
    }

    private func confirmClear() {
        let request = identity
        ToolUI.confirm(in: view.window, title: L10n.text("清除这个提供商的额度历史？"),
            detail: L10n.text("删除保留的观测记录。当前额度、认证和使用上限保留。"),
            action: L10n.text("清除历史"), destructive: true) { [weak self] in
                guard let self, request == identity else { return }
                store.clearQuotaHistory(providerID) { [weak self] result in
                    if case .success = result { self?.load() }
                }
            }
    }

    private func load(manual: Bool = false) {
        if manual {
            guard loadToken == nil, loadFeedback.phase != .reading else { return }
            loadFeedback.begin()
        }
        let request = identity
        resultIdentity = request
        lastObservation = quota?.observedAt
        let end = Date()
        let token = UUID()
        loadToken = token
        failure = nil
        guard store.isPreview || store.transport != nil else {
            loadToken = nil
            failure = TransportError.unavailable.localizedDescription
            loadFeedback.finish(succeeded: false)
            render()
            return
        }
        render()
        store.readQuotaHistory(providerID, since: end.addingTimeInterval(-range.duration)) { [weak self] result in
            guard let self, loadToken == token, request == identity else { return }
            loadToken = nil
            loadFeedback.finish(succeeded: (try? result.get()) != nil)
            switch result {
            case .success(let values): observations = values; intervalEnd = end
            case .failure(let error): failure = L10n.diagnostic(error.localizedDescription)
            }
            render()
        }
    }

#if VELUNE_DEV_CHECKS
    func installForCheck(_ samples: [QuotaHistorySample], end: Date) {
        _ = view
        loadToken = nil
        observations = samples
        intervalEnd = end
        failure = nil
        render()
    }
#endif
}
