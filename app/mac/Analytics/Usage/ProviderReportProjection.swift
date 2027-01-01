import Foundation
import VeluneBindings

extension ProviderReportFormatting {
    static func money(_ amount: Double, _ currency: String) -> String {
        "\(currency) \(amount.formatted(.number.precision(.fractionLength(2...6))))"
    }
    static func utcTimestamp(_ value: Int64) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyy-MM-dd HH:mm 'UTC'"
        return formatter.string(from: Date(timeIntervalSince1970: Double(value) / 1_000))
    }
    static func utcRange(_ start: Int64, _ end: Int64) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyy-MM-dd HH:mm"
        func date(_ value: Int64) -> String { formatter.string(from: Date(timeIntervalSince1970: Double(value) / 1_000)) }
        return L10n.text("{0} 至 {1} UTC", date(start), date(end))
    }
    static func sourceKind(_ kind: ProviderAnalyticsSourceKind) -> String {
        switch kind {
        case .chatgptSubscription: return L10n.text("ChatGPT 订阅账户")
        case .openAiOrganization: return L10n.text("OpenAI 组织 Usage / Costs")
        case .anthropicOrganization: return L10n.text("Anthropic 组织 Usage / Costs")
        }
    }
    static func scope(_ scope: ProviderAnalyticsScope, id: String?) -> String {
        let name: String
        switch scope {
        case .subscriptionAccount: name = L10n.text("订阅账户")
        case .organization: name = L10n.text("组织全量")
        case .project: name = L10n.text("项目")
        case .workspace: name = L10n.text("工作区")
        case .apiKey: name = L10n.text("API 密钥")
        }
        return id.map { L10n.text("{0}：{1}", name, $0) } ?? name
    }
    static func analyticsState(_ state: ProviderAnalyticsSourceState, kind: ProviderAnalyticsSourceKind) -> String {
        switch state {
        case .unsupported: return L10n.text("此提供商不支持报告")
        case .unconfigured: return L10n.text("尚未配置组织查询")
        case .unauthenticated: return L10n.text("需要登录或配置查询认证")
        case .refreshing: return L10n.text("正在查询")
        case .expired: return kind == .chatgptSubscription ? L10n.text("认证已过期，请重新登录") : L10n.text("上次报告已过期")
        case .available: return L10n.text("已取得报告")
        case .partialFailure: return L10n.text("部分数据未取得")
        case .failed: return L10n.text("查询失败，可刷新重试")
        }
    }
    static func analyticsArea(_ area: ProviderAnalyticsArea) -> String {
        switch area {
        case .accountUsage: return L10n.text("账户余额")
        case .bankedResets: return L10n.text("重置权益")
        case .profile: return L10n.text("账户用量")
        case .modelUsage: return L10n.text("按模型用量")
        case .organizationUsage: return L10n.text("组织用量")
        case .costs: return L10n.text("费用")
        case .spendLimit: return L10n.text("支出限额")
        case .rateLimits: return L10n.text("速率上限")
        }
    }
}

struct ProviderReportProjection {
    let report: ProviderAnalyticsReport
    let now: Date

    static var calendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        return calendar
    }

    static func monthStart(_ date: Date) -> Int64 {
        AnalyticsFormat.milliseconds(calendar.dateInterval(of: .month, for: date)!.start)
    }

    var month: Int64 { Self.monthStart(now) }

    var organizations: [ProviderAnalyticsOrganizationTotal] {
        report.organizationTotals.filter { $0.rangeStartAtMs == month }
    }

    var subscriptions: [ProviderAnalyticsSource] {
        report.sources.filter { $0.kind == .chatgptSubscription }
    }

    static func period(_ row: ProviderAnalyticsSource) -> String {
        switch (row.rangeStartAtMs, row.rangeEndAtMs) {
        case let (start?, end?): return ProviderReportFormatting.utcRange(start, end)
        case let (_, end?): return L10n.text("截至 {value}", ProviderReportFormatting.utcTimestamp(end))
        default: return row.profile?.statsAsOf.map { L10n.text("官方统计截至 {value}", $0) } ?? L10n.text("来源未报告周期")
        }
    }

    static func subscriptionMeasures(_ row: ProviderAnalyticsSource) -> String {
        row.profile?.lifetimeTokens.map { L10n.text("累计 {value} Token", AnalyticsFormat.tokens($0)) } ?? L10n.text("未报告")
    }
}
