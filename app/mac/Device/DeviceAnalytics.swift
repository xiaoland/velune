import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    func runAnalytics<T: Sendable>(source: String, operation: @escaping @Sendable (Transport) throws -> T,
                                   completion: @escaping (Result<T, Error>) -> Void) {
        guard !isPreview else {
            completion(.failure(TransportError.rejected(L10n.text("预览无法{value}。", source))))
            return
        }
        runRequest(operation, completion: completion)
    }

    @discardableResult
    func recordAnalyticsFailure(_ error: Error, source: String) -> String {
        recordProblem(error, source: source)
        return AppProblem.failure(error, source: source).localizedDetail
    }
}
