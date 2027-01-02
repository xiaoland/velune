#if DEBUG
import UIKit

extension PreviewData {
    /// Uses an isolated core journal and the same projection consumed by both settings windows.
    static func validateProblemJournal() async {
        let home = FileManager.default.temporaryDirectory.appendingPathComponent("problem-check-" + UUID().uuidString)
        let options = BindingTelemetryOptions(homeDirectory: home.path, platform: "ios", version: "check",
                                               developmentProfile: nil, runId: nil, localLogs: true)
        let owner: @Sendable () throws -> VeluneTelemetry = { try VeluneTelemetry.open(options: options) }
        let store = ProblemStore(scope: "check", owner: owner)
        let left = DeviceProblemsViewController(store: store)
        let right = DeviceProblemsViewController(store: store)
        let peer = "synthetic-device"
        let source = "刷新会话列表"
        // A startup read has finished on the worker but its installation is delayed.
        let startup = (await store.readSnapshot())!
        precondition(startup.records.isEmpty)
        let first = (await store.begin())!
        let activity = first.activity("configuration-list", source: source, context: "Synthetic device", origin: .device(peer))
        let failure = Failure(message: "synthetic unavailable", code: "synthetic_unavailable", phase: "check",
                              currentRevision: nil, failureClass: .unavailable)
        func failed(_ work: ProblemWork, at time: Int64) -> ProblemEvent {
            .failed(activity: activity, attempt: work.attempt, failure: failure, occurredAtUnixMs: time,
                    operationId: nil, userFacing: nil)
        }
        func agree(_ id: String?) {
            precondition(left.acceptanceProblemRow(source: source, peer: peer) == id)
            precondition(right.acceptanceProblemRow(source: source, peer: peer) == id)
            precondition(left.sections().flatMap { $0.1 }.map(\.id) == right.sections().flatMap { $0.1 }.map(\.id))
        }

        let firstEvent = failed(first, at: 100)
        await store.apply(firstEvent)
        precondition(store.items.count == 1 && store.items[0].count == 1)
        let initial = store.items[0]
        agree(initial.id)
        store.install(startup)
        precondition(store.items == [initial], "A late startup result must not overwrite a committed failure")
        await store.apply(firstEvent)
        precondition(store.items == [initial], "Replaying the same attempt cannot add an occurrence")

        let retry = (await store.begin())!
        precondition(retry.activityID("configuration-list", origin: .device(peer)) == activity.id)
        let retryEvent = failed(retry, at: 200)
        await store.apply(retryEvent)
        precondition(store.items.count == 1 && store.items[0].id == initial.id && store.items[0].count == 2)
        precondition(store.items[0].record.firstOccurredAtUnixMs == 100 && store.items[0].record.lastOccurredAtUnixMs == 200)
        agree(initial.id)

        // A different core owner over the same directory sees the committed failure.
        let reopened = ProblemStore(scope: "check", owner: owner)
        await reopened.reload()
        precondition(reopened.items == store.items)
        let recovered = (await reopened.begin())!
        await store.apply(.recovered(activityId: activity.id, throughAttempt: recovered.attempt, occurredAtUnixMs: 300))
        precondition(store.pendingCount == 0 && store.items[0].record.status == .recovered && store.items[0].count == 2)
        agree(nil)

        // A close using the first attempt is stale; closing the current row removes it.
        await store.dismiss(initial)
        precondition(store.items.count == 1)
        await store.dismiss(store.items[0])
        await store.apply(retryEvent)
        precondition(store.items.isEmpty)
        agree(nil)
        await reopened.reload()
        precondition(reopened.items.isEmpty, "A dismissed attempt must remain hidden after reopening the journal")
        let fresh = (await reopened.begin())!
        await reopened.apply(failed(fresh, at: 400))
        let afterRestart = ProblemStore(scope: "check", owner: owner)
        await afterRestart.reload()
        precondition(afterRestart.items == reopened.items && afterRestart.items.count == 1)
        // A healthy completed synchronous operation has no visible effect. Consecutive
        // settlements must enter the serial worker in main-actor completion order.
        let key = "window-save:check"
        let before = (await store.readSnapshot())!
        store.finishSynchronous(key: key, source: "保存窗口")
        let healthy = (await store.readSnapshot())!
        precondition(healthy.revision == before.revision && healthy.records == before.records)
        let error = MobileError.rejected("synthetic window save failure")
        store.finishSynchronous(key: key, source: "保存窗口", error: error)
        store.finishSynchronous(key: key, source: "保存窗口")
        let settled = (await store.readSnapshot())!
        let activityID = first.activityID(key, origin: nil)
        let resolved = settled.records.first { $0.activity.id == activityID }!
        precondition(resolved.status == .recovered && resolved.occurrences == 1)
        store.finishSynchronous(key: key, source: "保存窗口", error: error)
        await store.reload()
        let newFailure = store.items.first { $0.record.activity.id == activityID && $0.isOpen }!
        precondition(newFailure.record.attempt > resolved.attempt)
        print("PASS iPad problem journal attempt replay, count, recovery, dismissal, late startup result, two windows and reopen")
        await Task.detached { try? FileManager.default.removeItem(at: home) }.value
    }
}
#endif
