import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    @discardableResult
    func recordProblem(_ error: Error, source: String = AppProblem.defaultSource, activityKey: String? = nil,
                       presentWindow: Bool? = nil) -> AppProblem? {
        problemLog.recordProblem(error, source: source, activityKey: activityKey, presentWindow: presentWindow)
    }
    func recordProblem(_ message: String, source: String = AppProblem.defaultSource, presentWindow: Bool? = nil) {
        recordProblem(TransportError.rejected(message), source: source, presentWindow: presentWindow)
    }
    func presentProblem(_ problem: AppProblem) {
        let hub = DeviceHub.shared
        let device = peerID.map { hub?.name(of: $0) ?? $0 }
            ?? (hub?.state?.contacts.contains { $0.hostsSessions && !$0.paused } == true ? L10n.text("这台 Mac") : "")
        ProblemDetailWindows.shared.present(MergedProblem(store: self, device: device, problem: problem))
    }
    func appendProblems(_ values: [AppProblem]) { problemLog.appendProblems(values) }
    func clearActivityProblem(_ key: String) { problemLog.clearActivityProblem(key) }
}
