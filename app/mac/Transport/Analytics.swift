import Foundation
import VeluneBindings

extension Transport {
    func readObservedAnalytics(_ query: ObservedAnalyticsQuery) throws -> ObservedAnalyticsResult {
        try withApplication("readObservedAnalytics", .reads, .read) { try $0.readObservedAnalytics(query: query) }
    }

    func analyticsQuery(_ query: AnalyticsQuery) throws -> AnalyticsReport {
        try withApplication("analyticsQuery", .reads, .read) { try $0.analyticsQuery(query: query) }
    }

    func executionAnalyticsQuery(_ query: ExecutionAnalyticsQuery) throws -> ExecutionAnalyticsReport {
        try withApplication("executionAnalyticsQuery", .reads, .read) {
            try $0.executionAnalyticsQuery(query: query)
        }
    }

    func compareSessions(leftConversationID: String, rightConversationID: String, fromMs: Int64, toMs: Int64) throws -> SessionComparisonReport? {
        try withApplication("compareSessions", .reads, .read) {
            try $0.compareSessions(leftConversationId: leftConversationID, rightConversationId: rightConversationID, fromMs: fromMs, toMs: toMs)
        }
    }

    func exportConversationTrajectory(runtimeID: String, conversationID: String, options: TrajectoryExportOptions) throws -> TrajectoryExportResult {
        try withApplication("exportConversationTrajectory", .reads, .conversationRead) {
            try $0.exportConversationTrajectory(runtimeId: runtimeID, conversationId: conversationID, options: options)
        }
    }
}
