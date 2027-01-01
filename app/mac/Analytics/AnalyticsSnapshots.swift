import Foundation
import VeluneBindings

enum AnalyticsRange: Int, CaseIterable {
    case today, week, month

    static let titles = [L10n.text("今天"), L10n.text("7 天"), L10n.text("30 天")]

    func scope(now: Date, calendar: Calendar = .current) -> ObservedScope {
        let days = [1, 7, 30][rawValue]
        let today = calendar.startOfDay(for: now)
        let boundaries = (1 - days...0).compactMap { calendar.date(byAdding: .day, value: $0, to: today) }
            .map(AnalyticsFormat.milliseconds)
        let end = AnalyticsFormat.milliseconds(calendar.date(byAdding: .day, value: 1, to: today)!)
        return ObservedScope(fromMs: boundaries.first!, toMs: end, dayBoundariesMs: boundaries + [end],
                             projectId: nil, runtimeId: nil, providerId: nil, modelKey: nil)
    }
}

enum AnalyticsFormat {
    static func milliseconds(_ date: Date) -> Int64 { Int64(date.timeIntervalSince1970 * 1_000) }
    static func date(_ ms: Int64) -> Date { Date(timeIntervalSince1970: Double(ms) / 1_000) }
    static func day(_ ms: Int64) -> String { date(ms).formatted(.dateTime.month(.twoDigits).day(.twoDigits)) }
    static func time(_ ms: Int64) -> String { date(ms).formatted(.dateTime.month().day().hour().minute().second()) }

    static func number(_ value: UInt64?) -> String { value?.formatted() ?? "—" }
    static func tokens<T: BinaryInteger>(_ value: T?) -> String { value.flatMap(UInt64.init(exactly:)).map(compactTokens) ?? "—" }
    static func ms(_ value: UInt64?) -> String { value.map { $0.formatted() + " ms" } ?? "—" }
    static func decimal(_ value: Double?) -> String {
        value?.formatted(.number.precision(.fractionLength(0...1))) ?? "—"
    }
    static func rate(_ value: Double?) -> String {
        value?.formatted(.number.precision(.fractionLength(0...2))) ?? "—"
    }
    static func ratio(_ value: Double?) -> String {
        value?.formatted(.percent.precision(.fractionLength(0...1))) ?? "—"
    }
    static func ratio(_ count: UInt64, _ total: UInt64) -> String {
        ratio(total > 0 ? Double(count) / Double(total) : nil)
    }
    static func costs(_ values: [ObservedCost]) -> String {
        let groups = Dictionary(grouping: values, by: \.currency)
        return groups.keys.sorted().map { currency in
            let amount = groups[currency, default: []].reduce(0.0) { $0 + Double($1.amountMicros) / 1_000_000 }
            return "\(currency) \(amount.formatted(.number.precision(.fractionLength(2...6))))"
        }.joined(separator: " / ").nonEmpty ?? "—"
    }
    static func executionLocation(_ location: String) -> String {
        switch location {
        case "local": L10n.text("本机")
        case "ssh": L10n.text("SSH 远端")
        default: location
        }
    }
    static func requestStatus(_ request: AnalyticsRequest) -> String {
        let outcome: String
        switch request.outcome {
        case .completed: outcome = L10n.text("已完成")
        case .failed: outcome = L10n.text("失败")
        case .cancelled: outcome = L10n.text("已取消")
        case .rejected: outcome = L10n.text("被拒绝")
        case .incomplete: outcome = L10n.text("不完整")
        }
        return request.status.map { "HTTP \($0)  \(outcome)" } ?? outcome
    }
}

private extension String {
    var nonEmpty: String? { isEmpty ? nil : self }
}

extension ObservedScope {
    func day(_ bucket: UsageBucket) -> Self {
        var result = self
        result.fromMs = bucket.fromMs
        result.toMs = bucket.toMs
        result.dayBoundariesMs = [bucket.fromMs, bucket.toMs]
        return result
    }

    static func observation(at ms: Int64) -> Self {
        let next = ms + 1
        return Self(fromMs: ms, toMs: next, dayBoundariesMs: [ms, next],
                    projectId: nil, runtimeId: nil, providerId: nil, modelKey: nil)
    }

    var displayRange: String {
        L10n.text("{0} 至 {1}", AnalyticsFormat.time(fromMs), AnalyticsFormat.time(toMs))
    }
}

extension EvidenceFilter {
    static var all: Self {
        Self(source: nil, conversationId: nil, turnId: nil, requestId: nil, providerModelId: nil, issue: nil, minimumLatencyMs: nil)
    }
}

extension EvidenceQuery {
    init(scope: ObservedScope, kind: EvidenceKind, filter: EvidenceFilter = .all, sort: EvidenceSort = .recent) {
        self.init(scope: scope, kind: kind, filter: filter, sort: sort, cursor: nil)
    }
}
