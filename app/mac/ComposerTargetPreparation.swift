import Combine
import Foundation
import VeluneBindings

@MainActor
final class ComposerTargetPreparation: ObservableObject {
    @Published private(set) var failure: String?
    private(set) var prepared: PreparedComposerTarget?
    private(set) var requestID: UUID?
    private var needsRefresh = false
    private var retry = PollBackoff()
    private var lastInput: Input?

    struct Input: Equatable {
        let request: ComposerTargetRequest
        let choices: ComposerTargetChoices

        init(_ request: ComposerTargetRequest, choices: ComposerTargetChoices?) {
            self.request = request
            self.choices = normalizeComposerTargetChoices(choices: choices ??
                ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false))
        }
    }

    enum Intent { case prepare, refresh }

    enum Admission {
        case started(UUID)
        case alreadyRunning
        case refreshScheduled
        case backingOff
    }

    enum Completion { case stale, finished, refreshAgain }

    /// Backoff belongs to one selection. Selecting another agent must work immediately.
    func request(_ input: Input, intent: Intent = .prepare) -> Admission {
        if requestID != nil {
            guard intent == .refresh || input != lastInput else { return .alreadyRunning }
            needsRefresh = true
            return .refreshScheduled
        }
        if input != lastInput {
            lastInput = input
            retry.succeeded()
            if failure != nil { failure = nil }
        }
        guard intent == .refresh || failure == nil || retry.ready else { return .backingOff }
        let id = UUID()
        requestID = id
        return .started(id)
    }

    func preparedTarget(for request: ComposerTargetRequest, choices: ComposerTargetChoices?) -> PreparedComposerTarget? {
        guard let prepared, prepared.request == request else { return nil }
        if failure != nil, Input(request, choices: choices) != lastInput { return nil }
        return prepared
    }

    func finish(_ id: UUID) -> Completion {
        guard requestID == id else { return .stale }
        let result: Completion = needsRefresh ? .refreshAgain : .finished
        cancelRequest()
        return result
    }

    func accept(_ prepared: PreparedComposerTarget) {
        self.prepared = prepared
        retry.succeeded()
        failure = nil
    }

    @discardableResult
    func fail(_ message: String, clearPrepared: Bool = false) -> Bool {
        if clearPrepared { prepared = nil }
        retry.failed()
        guard failure != message else { return false }
        failure = message
        return true
    }

    func acceptPreview(_ prepared: PreparedComposerTarget) {
        self.prepared = prepared
        failure = nil
    }

    func rejectPreview(_ message: String) { failure = message }
    func retryNow() { retry.succeeded() }

    func cancelRequest() {
        requestID = nil
        needsRefresh = false
    }

    func reset() {
        retry = PollBackoff()
        lastInput = nil
        failure = nil
        prepared = nil
        cancelRequest()
    }
}
