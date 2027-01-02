#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func problemJournalChecks() -> Never {
    guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"],
          let resources = Bundle.main.resourceURL else { fatalError("Missing isolated check directory or resources") }
    let directory = URL(fileURLWithPath: output, isDirectory: true).appendingPathComponent("problem-journal")
    let transport = Transport(stateDirectory: directory, resourcesDirectory: resources)
    try! transport.prepareForLaunch()
    let first = DeviceStore(transport: transport)
    let second = DeviceStore(transport: transport)
    let journal = MacProblemJournal.shared(transport)
    let firstModel = MergedProblemsModel(local: first, hub: nil)
    let secondModel = MergedProblemsModel(local: second, hub: nil)
    let firstWindow = ProblemsWindowController(model: firstModel, selection: ProblemSelection())
    let secondWindow = ProblemsWindowController(model: secondModel, selection: ProblemSelection())
    let leftWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 480), styleMask: .titled, backing: .buffered, defer: true)
    let rightWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 480), styleMask: .titled, backing: .buffered, defer: true)
    leftWindow.contentViewController = firstWindow
    rightWindow.contentViewController = secondWindow
    _ = firstWindow.view
    _ = secondWindow.view

    func waitFor(_ message: String, _ ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(5)
        while !ready() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(ready(), message)
    }
    func drain() {
        var finished = false
        journal.afterPendingWrites { finished = true }
        waitFor("journal queue did not drain") { finished }
    }
    func work() -> ProblemWork { problemWorkForCheck(transport) }
    func fail(_ work: ProblemWork) {
        first.recordProblem(TransportError.rejected("synthetic read failure"), source: "synthetic read",
                            activityKey: "check:read", presentWindow: false, work: work)
        drain()
    }
    func agree(_ predicate: (AppProblem) -> Bool) {
        waitFor("both window models must install the same records") {
            let left = firstModel.entries.map(\.problem)
            let right = secondModel.entries.map(\.problem)
            return left.count == 1 && left == right && predicate(left[0])
        }
    }

    // Save the result of a startup read and deliver it after a newly committed failure.
    first.problemLog.load()
    drain()
    let startup = journal.snapshot!
    let original = work()
    fail(original)
    agree { $0.occurrences == 1 && $0.isOpen }
    let record = first.problems[0]
    journal.install(startup)
    agree { $0 == record }
    fail(original)
    agree { $0 == record }
    let retry = work()
    fail(retry)
    agree { $0.id == record.id && $0.occurrences == 2 && $0.occurredAt == record.occurredAt &&
            $0.lastOccurredAt! >= record.lastOccurredAt! && $0.isOpen }

    first.presentProblem(first.problems[0])
    second.presentProblem(second.problems[0])
    precondition(ProblemDetailWindows.shared.windowsForCheck.count == 1)
    first.clearActivityProblem("check:read", work: work())
    drain()
    agree { $0.id == record.id && $0.status == .recovered && $0.occurrences == 2 }
    second.problemLog.clearProblem(second.problems[0])
    drain()
    fail(retry)
    waitFor("dismissed attempt must not reappear in either window") {
        firstModel.entries.isEmpty && secondModel.entries.isEmpty &&
            ProblemDetailWindows.shared.windowsForCheck.isEmpty
    }
    // Submitting two completed synchronous failures must preserve main-actor order.
    first.problemLog.recordSynchronousProblem(TransportError.rejected("first completed save"), source: "synthetic synchronous save", presentWindow: false)
    second.problemLog.recordSynchronousProblem(TransportError.rejected("second completed save"), source: "synthetic synchronous save", presentWindow: false)
    drain()
    let left = first.problems.first { $0.detail == "first completed save" }!
    let right = first.problems.first { $0.detail == "second completed save" }!
    precondition(left.attempt! < right.attempt! && first.problems == second.problems)
    withExtendedLifetime((leftWindow, rightWindow)) {}
    print("PASS problem journal attempt replay, count, recovery, dismissal, two windows and late startup read")
    exit(0)
}
// Check entry points are synchronous, but AppKit must keep processing receipts
// while core storage work runs. The deadline turns a stuck worker into a failure.
@MainActor private final class ProblemCheckReply<T: Sendable> {
    var result: Result<T, Error>?
}

@MainActor func problemWorkerResultForCheck<T: Sendable>(_ operation: @escaping @Sendable () throws -> T) throws -> T {
    let reply = ProblemCheckReply<T>()
    DispatchQueue.global(qos: .userInitiated).async {
        let result = Result(catching: operation)
        DispatchQueue.main.async { reply.result = result }
    }
    let deadline = Date().addingTimeInterval(10)
    while reply.result == nil && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    guard let result = reply.result else { throw TransportError.rejected("Problem check worker did not finish") }
    return try result.get()
}

@MainActor func problemWorkForCheck(_ transport: Transport) -> ProblemWork {
    let work = try! problemWorkerResultForCheck { ProblemWork.begin(transport: transport) }
    guard let work else { preconditionFailure("Problem check could not allocate an attempt") }
    return work
}

@MainActor func drainProblemJournal(_ journal: MacProblemJournal) {
    var done = false
    journal.afterPendingWrites { done = true }
    let deadline = Date().addingTimeInterval(5)
    while !done && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    precondition(done)
}

@MainActor func problemWindowFixture(output: URL) -> (DeviceStore, Transport, MacProblemJournal, AppProblem, AppProblem) {
    let problemTransport = Transport(stateDirectory: output.appendingPathComponent("tool-problems"),
                                     resourcesDirectory: Bundle.main.resourceURL!)
    try! problemTransport.prepareForLaunch()
    let problemDevice = DeviceStore(transport: problemTransport)
    let journal = MacProblemJournal.shared(problemTransport)
    let message = "执行设备暂时无法读取历史索引。连接恢复后可以重新读取会话列表。"
    let source = "读取会话列表"
    let copy = UserFacing(title: LocalizedText(template: source, args: []),
                          explanation: LocalizedText(template: "暂时无法连接设备或外部服务。请稍后重试。", args: []),
                          recovery: [.retry])
    func insert(_ key: String, detail: String, time: Int64, operation: String?, copy: UserFacing?) {
        let work = problemWorkForCheck(problemTransport)
        let activity = ProblemActivity(id: key, operation: LocalizedText(template: source, args: []),
                                       subject: "这台 Mac", conversationId: nil, peerId: nil)
        let failure = Failure(message: detail, code: "history_unavailable", phase: "read", currentRevision: nil,
                              failureClass: .unavailable)
        let event = ProblemEvent.failed(activity: activity, attempt: work.attempt, failure: failure,
                                        occurredAtUnixMs: time, operationId: operation, userFacing: copy)
        journal.update({ try $0.applyProblemEvent(scope: $1, event: event) })
    }
    insert("history:synthetic", detail: message, time: 1_782_000_000_000, operation: "synthetic-operation-42", copy: copy)
    insert("local:synthetic", detail: message + "\r\nCaused by: configuredBinary=/tmp/synthetic\nCaused by: ENOENT",
           time: 1_782_000_002_000, operation: nil, copy: nil)
    drainProblemJournal(journal)
    return (problemDevice, problemTransport, journal, problemDevice.problems.first!, problemDevice.problems.last!)
}

#endif
