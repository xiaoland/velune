import Foundation
import VeluneBindings

extension ComposerQuotaEntry: Identifiable {
    var title: String {
        switch origin {
        case .provider: name
        case .runtimeLogin: L10n.text("{value}的登录额度", name)
        case .conversationRecord: L10n.text("{value}会话记录中的限额", name)
        }
    }
    var quota: QuotaObservation { observation }
    var windows: [QuotaWindowObservation] { observation.windows.filter(\.appliesToAnyModel) }
    var isRecorded: Bool { if case .conversationRecord = origin { true } else { false } }
    func limit(for windowID: String) -> UInt8? { limits.first { $0.windowId == windowID }?.maxUsedPercent }
}

extension ComposerQuotaCredits {
    /// The balance line or the reason there is none, worded by the core.
    func text(lastReading: Bool = false) -> String {
        L10n.text(quotaCreditsText(credits: self, lastReading: lastReading))
    }
}

struct ComposerQuotaBinding: Equatable, Sendable {
    let gatewayID: String
    let providers: [ProviderQuotaBinding]
}

struct ComposerQuotaRecord: Equatable, Sendable {
    let id: String
    let contextRuntimeID: String
    let runtimeID: String?
    let modelSelection: ModelSelection?
    let limits: [RateLimit]
}

struct ComposerQuotaRequest: Equatable, Sendable {
    let runtimeID: String
    let selection: ModelSelection?
    let conversationID: String?
    let recordedQuota: [ComposerQuotaRecord]
    let binding: ComposerQuotaBinding?
    let configurationRevision: UInt64
    let providerReportRevision: UInt64
}
