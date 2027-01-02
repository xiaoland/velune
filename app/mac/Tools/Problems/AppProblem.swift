import AppKit
import Combine
import VeluneBindings

struct AppProblem: Identifiable, Sendable, Equatable {
    let id: String
    let occurredAt: Date
    let source: String
    let detail: String
    let failureClass: FailureClass?
    let code: String?
    let phase: String?
    let operationID: String?
    var activityKey: String?
    var userFacing: UserFacing? = nil
    var resolvedAt: Date? = nil
    var shutdownWorkIDs: [String] = []
    var attempt: UInt64? = nil
    var occurrences: UInt64 = 1
    var lastOccurredAt: Date? = nil
    var status: ProblemStatus = .open
    var subject: String? = nil
    var conversationID: String? = nil
    var coreFailure: Failure? = nil

    var failure: Failure {
        coreFailure ?? Failure(message: detail, code: code ?? "application_failed", phase: phase ?? "macos",
                               currentRevision: nil, failureClass: failureClass ?? .defect)
    }

    func forConversation(_ id: String) -> AppProblem {
        var copy = self
        copy.conversationID = id
        return copy
    }

    func referencing(activityID: String, attempt: UInt64) -> AppProblem {
        var copy = self
        copy.activityKey = activityID
        copy.attempt = attempt
        return copy
    }

    func references(_ record: AppProblem) -> Bool {
        id == record.id || (attempt != nil && attempt == record.attempt && activityKey == record.activityKey)
    }

    var isOpen: Bool { status == .open }
    var stateText: String {
        switch status {
        case .open: L10n.text("未恢复")
        case .recovered: L10n.text("已恢复")
        case .superseded: L10n.text("已结束")
        case .dismissed: L10n.text("已结束")
        }
    }


    // Callers and saved diagnostics use this source to request the underlying operation’s name.
    static let defaultSource = "操作"

    static func failure(_ error: Error, source: String = defaultSource, activityKey: String? = nil) -> AppProblem {
        if let error = error as? BindingError { return failure(Transport.transportError(for: error), source: source, activityKey: activityKey) }
        if let transport = error as? TransportError {
            switch transport {
            case .operation(let operation, let cause):
                return failure(cause, source: source == defaultSource ? operation : source, activityKey: activityKey)
            case .diagnostic(let failureClass, let detail, let code, let phase, let operationID, let userFacing):
                return AppProblem(id: UUID().uuidString, occurredAt: Date(), source: source, detail: detail, failureClass: failureClass, code: code, phase: phase,
                                  operationID: operationID.isEmpty ? nil : operationID, activityKey: activityKey, userFacing: userFacing)
            default: break
            }
        }
        return AppProblem(id: UUID().uuidString, occurredAt: Date(), source: source, detail: error.localizedDescription, failureClass: nil, code: nil, phase: nil,
                          operationID: nil, activityKey: activityKey)
    }

    // The core names the operation. Its generic fallback shares the default source token, so a caller's own label wins then.
    var title: String {
        if let title = userFacing?.title, title.template != Self.defaultSource { return L10n.text(title) }
        return source == Self.defaultSource || sourceIsIdentifier ? L10n.text("操作") : L10n.text(source)
    }

    // Operation names such as `bindings.list` or `deleteRuntime`, as opposed to a caller's label.
    private var sourceIsIdentifier: Bool {
        source.first.map { $0.isASCII && $0.isLowercase } == true
            && source.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || "._-".contains($0)) }
    }

    // The caller's label when it adds something the title lacks, e.g. which conversation or agent.
    var context: String? {
        guard source != Self.defaultSource, !sourceIsIdentifier else { return nil }
        let label = L10n.text(source)
        return title.contains(label) ? nil : label
    }

    var headline: String { context.map { L10n.text("{0}：{1}", $0, title) } ?? title }

    var explanation: String? { userFacing.map { L10n.text($0.explanation) } }

    var localizedDetail: String { L10n.diagnostic(detail) }

    var diagnosticText: String {
        [
            L10n.text("问题编号：{value}", id),
            operationID.map { L10n.text("操作编号：{value}", $0) },
            L10n.text("时间：{value}", occurredAt.formatted(date: .numeric, time: .standard)),
            L10n.text("标题：{value}", title),
            explanation.map { L10n.text("说明：{value}", $0) },
            L10n.text("来源：{value}", source),
            failureClass.map { L10n.text("类别：{value}", String(describing: $0)) },
            L10n.text("详情：{value}", detail),
            subject,
            lastOccurredAt.map { L10n.text("末次发生") + " " + $0.formatted(date: .numeric, time: .standard) },
            attempt.map { _ in L10n.text("发生次数") + " " + String(occurrences) },
            resolvedAt.map { stateText + " " + $0.formatted(date: .numeric, time: .standard) },
            code.map { L10n.text("代码：{value}", $0) },
            phase.map { L10n.text("阶段：{value}", $0) },
        ].compactMap { $0 }.joined(separator: "\n")
    }
}

extension AppProblem {
    init(record: ProblemRecord) {
        id = record.id
        occurredAt = Date(timeIntervalSince1970: Double(record.firstOccurredAtUnixMs) / 1000)
        lastOccurredAt = Date(timeIntervalSince1970: Double(record.lastOccurredAtUnixMs) / 1000)
        source = L10n.text(record.activity.operation)
        detail = record.failure.message
        failureClass = record.failure.failureClass
        code = record.failure.code
        phase = record.failure.phase
        operationID = record.operationId
        activityKey = record.activity.id
        userFacing = record.userFacing
        resolvedAt = record.endedAtUnixMs.map { Date(timeIntervalSince1970: Double($0) / 1000) }
        status = record.status
        attempt = record.attempt
        occurrences = record.occurrences
        subject = record.activity.subject
        conversationID = record.activity.conversationId
        coreFailure = record.failure
    }

}
