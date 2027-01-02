import AppKit
import VeluneBindings

@MainActor
final class AnalyticsStore {
    typealias Read<Query, Value> = (Query, @escaping (Result<Value, Error>) -> Void) -> Void

    enum ProviderRefresh { case ifNeeded, force }

    struct Trajectory: Sendable {
        let runtimeID: String
        let conversationID: String
        let options: TrajectoryExportOptions
    }

    struct Comparison: Sendable {
        let leftID: String
        let rightID: String
        let scope: ObservedScope
    }

    let read: Read<ObservedAnalyticsQuery, ObservedAnalyticsResult>
    let provider: Read<ProviderRefresh, ProviderAnalyticsReport>
    let trajectory: Read<Trajectory, TrajectoryExportResult>
    let gatewayReport: Read<AnalyticsQuery, AnalyticsReport>
    let executionReport: Read<ExecutionAnalyticsQuery, ExecutionAnalyticsReport>
    let sessionComparison: Read<Comparison, SessionComparisonReport?>
    let now: () -> Date
    var previewConversation: ((String, NSView) -> Void)?

    init(store: DeviceStore) {
        previewConversation = { id, origin in
            AuxiliaryWindowController.previewConversation(store.address(of: id), from: origin)
        }
        read = { query, completion in
            store.runAnalytics(source: L10n.text("读取分析"), operation: { try $0.readObservedAnalytics(query) }) { result in
                if case .failure(let error) = result { store.recordAnalyticsFailure(error, source: L10n.text("读取分析")) }
                completion(result)
            }
        }
        provider = { refresh, completion in store.readProviderAnalytics(refresh: refresh == .force, completion: completion) }
        trajectory = { request, completion in
            store.runAnalytics(source: L10n.text("导出会话轨迹"), operation: {
                try $0.exportConversationTrajectory(runtimeID: request.runtimeID, conversationID: request.conversationID,
                                                    options: request.options)
            }, completion: completion)
        }
        gatewayReport = { query, completion in
            store.runAnalytics(source: L10n.text("读取网关统计"), operation: { try $0.analyticsQuery(query) }, completion: completion)
        }
        executionReport = { query, completion in
            store.runAnalytics(source: L10n.text("读取执行对比"), operation: { try $0.executionAnalyticsQuery(query) }, completion: completion)
        }
        sessionComparison = { query, completion in
            store.runAnalytics(source: L10n.text("读取会话对比"), operation: {
                try $0.compareSessions(leftConversationID: query.leftID, rightConversationID: query.rightID,
                                       fromMs: query.scope.fromMs, toMs: query.scope.toMs)
            }, completion: completion)
        }
        now = Date.init
    }

    #if VELUNE_DEV_CHECKS
    init(read: @escaping Read<ObservedAnalyticsQuery, ObservedAnalyticsResult>,
         provider: @escaping Read<ProviderRefresh, ProviderAnalyticsReport>,
         trajectory: @escaping Read<Trajectory, TrajectoryExportResult> = unsupported,
         gatewayReport: @escaping Read<AnalyticsQuery, AnalyticsReport> = unsupported,
         executionReport: @escaping Read<ExecutionAnalyticsQuery, ExecutionAnalyticsReport> = unsupported,
         sessionComparison: @escaping Read<Comparison, SessionComparisonReport?> = unsupported,
         now: @escaping () -> Date) {
        self.read = read
        self.provider = provider
        self.now = now
        self.trajectory = trajectory
        self.gatewayReport = gatewayReport
        self.executionReport = executionReport
        self.sessionComparison = sessionComparison
    }

    nonisolated private static func unsupported<Query, Value>(_ query: Query, done: @escaping (Result<Value, Error>) -> Void) {
        done(.failure(CocoaError(.featureUnsupported)))
    }
    #endif
}

/// A page can have multiple independent reads. Only the latest result of each can update it.
@MainActor final class LatestAnalyticsRead {
    private var latest = LatestRead()
    private var onSuperseded: (() -> Void)?

    func invalidate() {
        latest.invalidate()
        onSuperseded?()
        onSuperseded = nil
    }

    func load<Query, Value>(_ query: Query, using read: AnalyticsStore.Read<Query, Value>,
                            receive: @escaping (Result<Value, Error>) -> Void) {
        invalidate()
        let request = latest.begin()
        let batch = AnalyticsRefreshBatch.current
        batch?.beginRead()
        onSuperseded = { batch?.endRead(succeeded: false) }
        read(query) { [weak self] result in
            guard let self else { batch?.endRead(succeeded: false); return }
            guard latest.finish(request) else { return }
            onSuperseded = nil
            if let batch {
                batch.collect { receive(result) }
                batch.endRead(succeeded: (try? result.get()) != nil)
            } else {
                receive(result)
            }
        }
    }
}


/// A refresh may start several sibling reads or start reads from a receipt.
@MainActor final class AnalyticsRefreshBatch {
    static private(set) var current: AnalyticsRefreshBatch?
    private var pending = 1
    private var succeeded = true
    private let finished: (Bool) -> Void

    init(finished: @escaping (Bool) -> Void) { self.finished = finished }

    func collect(_ action: () -> Void) {
        let previous = Self.current
        Self.current = self
        defer { Self.current = previous }
        action()
    }

    func beginRead() { pending += 1 }

    func endRead(succeeded: Bool) {
        self.succeeded = self.succeeded && succeeded
        pending -= 1
        if pending == 0 { finished(self.succeeded) }
    }
}
