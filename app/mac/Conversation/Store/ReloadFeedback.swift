import Combine
import Foundation

/// What the refresh control shows for a refresh the user asked for. Background reads never appear here.
/// A read of an unchanged session leaves the transcript as it was, so completion needs its own signal.
@MainActor final class ReloadFeedback: ObservableObject {
    enum Phase { case idle, reading, done }

    @Published private(set) var phase = Phase.idle
    private var startedAt = Date.distantPast
    private var next: Task<Void, Never>?
    /// Long enough to notice when the read itself takes a fraction of a second.
    private static let shortestReading: TimeInterval = 0.6
    private static let doneDuration: TimeInterval = 1.5

    func begin() {
        next?.cancel()
        startedAt = Date()
        phase = .reading
    }

    /// The scope the user was watching went away; nothing should keep spinning for it.
    func reset() {
        next?.cancel()
        phase = .idle
    }

    func finish(succeeded: Bool) {
        guard phase == .reading else { return }
        let rest = max(0, Self.shortestReading - Date().timeIntervalSince(startedAt))
        next?.cancel()
        next = Task { [weak self] in
            try? await Task.sleep(for: .seconds(rest))
            guard !Task.isCancelled else { return }
            self?.phase = succeeded ? .done : .idle
            guard succeeded else { return }
            try? await Task.sleep(for: .seconds(Self.doneDuration))
            guard !Task.isCancelled else { return }
            self?.phase = .idle
        }
    }
}
