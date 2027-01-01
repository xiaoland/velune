import Foundation

struct PollBackoff {
    private(set) var failures = 0
    private var notBefore = Date.distantPast
    var ready: Bool { Date() >= notBefore }
    mutating func failed() {
        failures += 1
        notBefore = Date().addingTimeInterval(min(30, 0.6 * pow(2, Double(min(failures, 6)))))
    }
    mutating func succeeded() { failures = 0; notBefore = .distantPast }
}
