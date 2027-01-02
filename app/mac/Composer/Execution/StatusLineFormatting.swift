import Foundation
import VeluneBindings

struct ConversationStatus: Equatable {
    var conversationID: String?
    var directory: String?
    var usage = ConversationUsage()

    var contextFraction: Double? {
        guard let tokens = usage.contextTokens, let window = usage.contextWindow, window > 0 else { return nil }
        return min(Double(tokens) / Double(window), 1)
    }
    func has(_ item: StatusLineItem) -> Bool {
        switch item {
        case .contextUsage: usage.contextTokens != nil
        case .sessionTokens: usage.sessionTokens != nil
        case .workingDirectory: directory != nil
        case .rateLimits: false
        case .sessionCost: usage.sessionCostMicroUsd != nil
        }
    }
}

enum StatusFormat {
    static func percent(_ fraction: Double) -> String {
        fraction > 0 && fraction < 0.01 ? "<1%" : fraction.formatted(.percent.precision(.fractionLength(0)))
    }
    static func context(_ used: Double, _ display: UsageDisplay, short: Bool = false) -> String {
        guard display == .remaining else { return percent(used) }
        let remaining = used > 0 && used < 0.01 ? ">99%" : percent(1 - used)
        return short ? remaining : L10n.text("剩余 {value}", remaining)
    }
    static func short(_ tokens: UInt64) -> String { compactTokens(value: tokens) }
    static func cost(_ microUSD: UInt64) -> String {
        (Double(microUSD) / 1_000_000).formatted(.currency(code: "USD").precision(.fractionLength(microUSD < 10_000 ? 4 : 2)))
    }
}

extension UInt64 {
    func subtractingClamped(_ used: UInt64) -> UInt64 { used >= self ? 0 : self - used }
}

extension PromptCache {
    func countdown(at now: Date = Date()) -> String {
        let remaining = max(0, Double(expiresAtUnixMs) / 1000 - now.timeIntervalSince1970)
        guard remaining > 0 else { return L10n.text("已过期") }
        let seconds = Int(ceil(remaining))
        return L10n.text("剩余 {value}", L10n.text("{0} 分 {1} 秒", seconds / 60, seconds % 60))
    }
}
