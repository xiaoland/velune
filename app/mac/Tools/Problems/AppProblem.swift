import AppKit
import Combine
import VeluneBindings

struct AppProblem: Identifiable, Sendable, Equatable {
    let id: UUID
    let occurredAt: Date
    let source: String
    let detail: String
    let failureClass: FailureClass?
    let code: String?
    let phase: String?
    let operationID: String?
    let activityKey: String?
    var userFacing: UserFacing? = nil
    var resolvedAt: Date? = nil
    var shutdownWorkIDs: [String] = []

    func record(peerID: String?) -> DiagnosticProblem {
        DiagnosticProblem(id: id.uuidString, occurredAtUnixMs: Int64(occurredAt.timeIntervalSince1970 * 1000), source: source, detail: detail,
                          code: code, phase: phase, operationId: operationID, peerId: peerID, activityKey: activityKey,
                          resolvedAtUnixMs: resolvedAt.map { Int64($0.timeIntervalSince1970 * 1000) },
                          failureClass: failureClass ?? .defect, title: userFacing?.title, explanation: userFacing?.explanation, recovery: userFacing?.recovery,
                          shutdownWorkIds: shutdownWorkIDs)
    }
    static func restored(_ value: DiagnosticProblem) -> AppProblem? {
        guard let id = UUID(uuidString: value.id) else { return nil }
        let copy = value.title.flatMap { title in
            value.explanation.map { UserFacing(title: title, explanation: $0, recovery: value.recovery ?? []) }
        }
        return AppProblem(id: id, occurredAt: Date(timeIntervalSince1970: Double(value.occurredAtUnixMs) / 1000), source: value.source, detail: value.detail,
                          failureClass: value.failureClass, code: value.code, phase: value.phase, operationID: value.operationId, activityKey: value.activityKey,
                          userFacing: copy, resolvedAt: value.resolvedAtUnixMs.map { Date(timeIntervalSince1970: Double($0) / 1000) },
                          shutdownWorkIDs: value.shutdownWorkIds)
    }

    // Callers and saved diagnostics use this source to request the underlying operation’s name.
    static let defaultSource = "操作"

    static func failure(_ error: Error, source: String = defaultSource, activityKey: String? = nil) -> AppProblem {
        if let transport = error as? TransportError {
            switch transport {
            case .operation(let operation, let cause):
                return failure(cause, source: source == defaultSource ? operation : source, activityKey: activityKey)
            case .diagnostic(let failureClass, let detail, let code, let phase, let operationID, let userFacing):
                return AppProblem(id: UUID(), occurredAt: Date(), source: source, detail: detail, failureClass: failureClass, code: code, phase: phase,
                                  operationID: operationID.isEmpty ? nil : operationID, activityKey: activityKey, userFacing: userFacing)
            default: break
            }
        }
        return AppProblem(id: UUID(), occurredAt: Date(), source: source, detail: error.localizedDescription, failureClass: nil, code: nil, phase: nil,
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
            L10n.text("问题编号：{value}", id.uuidString),
            operationID.map { L10n.text("操作编号：{value}", $0) },
            L10n.text("时间：{value}", occurredAt.formatted(date: .numeric, time: .standard)),
            L10n.text("标题：{value}", title),
            explanation.map { L10n.text("说明：{value}", $0) },
            L10n.text("来源：{value}", source),
            failureClass.map { L10n.text("类别：{value}", String(describing: $0)) },
            L10n.text("详情：{value}", detail),
            resolvedAt.map { L10n.text("已恢复：{value}", $0.formatted(date: .numeric, time: .standard)) },
            code.map { L10n.text("代码：{value}", $0) },
            phase.map { L10n.text("阶段：{value}", $0) },
        ].compactMap { $0 }.joined(separator: "\n")
    }
}
