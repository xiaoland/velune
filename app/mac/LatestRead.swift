import Foundation

/// Read ownership, independent of how the worker is scheduled. A newer read or
/// an authoritative update revokes the previous request's right to install a result.
struct LatestRead {
    private(set) var current: UUID?

    mutating func begin() -> UUID {
        let token = UUID()
        current = token
        return token
    }

    mutating func finish(_ token: UUID) -> Bool {
        guard current == token else { return false }
        invalidate()
        return true
    }

    mutating func invalidate() { current = nil }
}
