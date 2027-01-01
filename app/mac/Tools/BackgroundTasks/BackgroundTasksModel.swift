import Combine
import Foundation
import VeluneBindings

extension ConversationStore {
    var canShowBackgroundTasks: Bool {
        guard pendingConversationID == nil else { return false }
        let kind = device.runtimeInstances.first { $0.id == projectionRuntimeID }?.typeId
        return !isUnsentConversation && (kind == .pi || kind == .claudeCode || kind == .codex166)
    }
}

extension BackgroundTaskStatus {
    var isTerminal: Bool {
        switch self {
        case .completed, .failed, .cancelled: true
        case .running, .stopping, .unknown: false
        }
    }

    var label: String {
        switch self {
        case .running: L10n.text("运行中")
        case .stopping: L10n.text("正在停止")
        case .completed: L10n.text("已完成")
        case .failed: L10n.text("失败")
        case .cancelled: L10n.text("已停止")
        case .unknown: L10n.text("状态未知")
        }
    }
}
extension BackgroundTaskInfo {
    var kindLabel: String {
        switch kind {
        case "shell", "local_bash", "run": "Shell"
        case "monitor": L10n.text("监视任务")
        case "mcp_task": L10n.text("MCP 任务")
        case "delegate": L10n.text("委派任务")
        case "fusion": L10n.text("汇总任务")
        case "local_agent", "agent-shell", "managed", "attested": L10n.text("代理任务")
        case "local_workflow": L10n.text("工作流")
        default: L10n.text("后台任务")
        }
    }
}

private struct BackgroundTaskIdentity: Hashable {
    let id: String
    let kind: String
    let title: String
    let child: String?

    init(_ task: BackgroundTaskInfo) {
        id = task.id
        kind = task.kind
        title = task.title
        child = task.childSessionId
    }
}

@MainActor final class BackgroundTaskDismissals: ObservableObject {
    private struct Entry: Equatable {
        let identity: BackgroundTaskIdentity
        let status: BackgroundTaskStatus
    }
    @Published private var byConversation: [String: [String: Entry]] = [:]

    func contains(_ task: BackgroundTaskInfo, in scope: String) -> Bool {
        task.status.isTerminal && clearedStatus(of: task, in: scope) != nil
    }

    func clearedStatus(of task: BackgroundTaskInfo, in scope: String) -> BackgroundTaskStatus? {
        guard let entry = byConversation[scope]?[task.id], entry.identity == BackgroundTaskIdentity(task) else { return nil }
        return entry.status
    }

    func clearFinished(_ tasks: [BackgroundTaskInfo], in scope: String) {
        var entries = byConversation[scope] ?? [:]
        for task in tasks where task.status.isTerminal {
            entries[task.id] = Entry(identity: BackgroundTaskIdentity(task), status: task.status)
        }
        if !entries.isEmpty { byConversation[scope] = entries }
    }

    func restore(in scope: String) { byConversation.removeValue(forKey: scope) }

    func observe(_ tasks: [BackgroundTaskInfo], in scope: String) {
        guard let previous = byConversation[scope] else { return }
        var entries = previous
        for task in tasks {
            guard let known = entries[task.id] else { continue }
            if task.status == .running || task.status == .stopping || known.identity != BackgroundTaskIdentity(task) {
                entries.removeValue(forKey: task.id)
            }
        }
        if entries != previous { byConversation[scope] = entries.isEmpty ? nil : entries }
    }
}

@MainActor final class BackgroundTasksModel: ObservableObject {
    let dismissals: BackgroundTaskDismissals
    @Published var tasks: [BackgroundTaskInfo] = []
    @Published var issue: String?
    private(set) var managedElsewhere = false
    @Published private(set) var live: Bool?
    @Published var loading = false
    @Published private(set) var refreshing = false
    /// Completion signal for manual refreshes; polling never touches it.
    let feedback = ReloadFeedback()
    @Published var output: BackgroundTaskOutput?
    @Published var outputIssue: String?
    @Published private(set) var readingOutput = false
    let outputFeedback = ReloadFeedback()
    @Published var stopping: Set<String> = []
    @Published var finishedExpanded = false
    private var key = ""
    private var generation: UInt64 = 0
    private var outputGeneration: UInt64 = 0
    private var pendingList = false
    private var queuedList = false
    private var pendingManualRefresh = false
    private var pendingOutput = false
    private var queuedOutput = false
    private var outputTask: String?
    private var outputRequestID: String?
    private weak var source: ConversationStore?

    init(dismissals: BackgroundTaskDismissals? = nil) {
        self.dismissals = dismissals ?? BackgroundTaskDismissals()
    }

    func reset(_ store: ConversationStore) {
        generation &+= 1; outputGeneration &+= 1
        source = store; key = identity(store)
        tasks = []; issue = nil; managedElsewhere = false; live = nil; loading = false; output = nil; outputIssue = nil; outputTask = nil
        readingOutput = false; outputFeedback.reset(); outputRequestID = nil
        feedback.reset()
        pendingList = false; queuedList = false; pendingManualRefresh = false; refreshing = false
        pendingOutput = false; queuedOutput = false; stopping = []
        finishedExpanded = false
    }
    var listedTasks: [BackgroundTaskInfo] { tasks.filter { !dismissals.contains($0, in: key) } }
    var hasClearedTasks: Bool { tasks.contains { dismissals.contains($0, in: key) } }

    func clearFinished() {
        dismissals.clearFinished(tasks, in: key)
        finishedExpanded = false
    }

    func restoreFinished() {
        dismissals.restore(in: key)
        finishedExpanded = true
    }

    func apply(_ value: BackgroundTaskList) {
        dismissals.observe(value.tasks, in: key)
        if value.live {
            tasks = value.tasks
        } else {
            markConnectionUnavailable(reported: value.tasks)
        }
        managedElsewhere = value.managedElsewhere
        issue = value.issue
        live = value.live
    }

    private func markConnectionUnavailable(reported: [BackgroundTaskInfo] = []) {
        let terminals = Dictionary(tasks.filter { $0.status.isTerminal }.map { (BackgroundTaskIdentity($0), $0.status) },
                                   uniquingKeysWith: { _, latest in latest })
        tasks = (reported.isEmpty ? tasks : reported).map {
            var task = $0
            if task.status == .unknown {
                task.status = terminals[BackgroundTaskIdentity(task)] ?? dismissals.clearedStatus(of: task, in: key) ?? .unknown
            } else if !task.status.isTerminal {
                task.status = .unknown
            }
            task.canStop = false
            task.canReadOutput = false
            return task
        }
    }

    private func identity(_ store: ConversationStore) -> String { (store.projectionRuntimeID ?? "") + "\n" + (store.loadedConversationID ?? "") }
    private func target() -> (Transport, String, String)? {
        guard let source, source.canShowBackgroundTasks, identity(source) == key, let transport = source.device.transport,
              let runtime = source.projectionRuntimeID, let conversation = source.loadedConversationID else { return nil }
        return (transport, runtime, conversation)
    }
    private func reportUnavailableConnection() {
        markConnectionUnavailable()
        live = false
        issue = L10n.text("暂时无法连接执行设备。连接恢复后可重试。")
    }
    func listChanges() -> AsyncStream<Void> {
        source?.device.dataChanges([.backgroundTasks])
            ?? AsyncStream { $0.finish() }
    }

    func follow(_ store: ConversationStore) async {
        reset(store)
        let changes = store.device.dataChanges([.backgroundTasks])
        reload()
        for await _ in changes {
            guard !Task.isCancelled else { return }
            reload()
        }
    }

    func reload(manual: Bool = false) {
        if manual { feedback.begin() }
        if pendingList {
            queuedList = true
            if manual && !refreshing {
                pendingManualRefresh = true
                refreshing = true
            }
            return
        }
        guard let (transport, runtime, conversation) = target() else {
            if manual {
                reportUnavailableConnection()
                feedback.finish(succeeded: false)
            }
            return
        }
        pendingList = true; refreshing = manual; loading = live == nil && issue == nil && !manual
        let captured = key, epoch = generation
        DispatchQueue.global(qos: .utility).async {
            let result = Result { try transport.backgroundTasks(runtimeID: runtime, conversationID: conversation, manual: manual) }
            DispatchQueue.main.async { [weak self] in
                guard let self, key == captured, generation == epoch else { return }
                let retryManually = pendingManualRefresh
                pendingManualRefresh = false
                pendingList = false; loading = false; refreshing = false
                guard let source, identity(source) == captured else { return }
                if manual { self.feedback.finish(succeeded: (try? result.get()) != nil) }
                switch result {
                case .success(let value): apply(value)
                case .failure(let error):
                    markConnectionUnavailable()
                    live = false
                    issue = error.localizedDescription
                }
                let shouldRead = queuedList
                queuedList = false
                if shouldRead { reload(manual: retryManually) }
            }
        }
    }
    func stop(_ task: BackgroundTaskInfo) {
        guard task.canStop, !stopping.contains(task.id), let (transport, runtime, conversation) = target() else { return }
        stopping.insert(task.id)
        let captured = key, epoch = generation
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { try transport.stopBackgroundTask(runtimeID: runtime, conversationID: conversation, taskID: task.id) }
            DispatchQueue.main.async { [weak self] in
                guard let self, target() != nil, key == captured, generation == epoch else { return }
                stopping.remove(task.id)
                switch result {
                case .success(let value): apply(value)
                case .failure(let error): issue = error.localizedDescription
                }
            }
        }
    }
    func outputChanges() -> AsyncStream<Void> {
        source?.device.dataChanges([.backgroundOutput, .backgroundTasks])
            ?? AsyncStream { $0.finish() }
    }
    func readOutput(_ task: BackgroundTaskInfo, refresh: Bool = false) {
        guard let (transport, runtime, conversation) = target() else {
            if refresh && source != nil { reportUnavailableConnection() }
            outputFeedback.finish(succeeded: false)
            return
        }
        guard task.canReadOutput else { outputFeedback.finish(succeeded: false); return }
        if refresh || outputTask != task.id {
            outputGeneration &+= 1
            if output?.taskId != task.id { output = nil }
            if outputTask != task.id { outputIssue = nil }
            outputTask = task.id; outputRequestID = nil; readingOutput = true; pendingOutput = false; queuedOutput = false
        }
        guard readingOutput else { return }
        if pendingOutput { queuedOutput = true; return }
        pendingOutput = true
        let captured = key, epoch = generation, outputEpoch = outputGeneration, request = outputRequestID
        DispatchQueue.global(qos: .utility).async {
            let result = Result { try transport.backgroundTaskOutput(runtimeID: runtime, conversationID: conversation, taskID: task.id, requestID: request) }
            DispatchQueue.main.async { [weak self] in
                guard let self, key == captured, generation == epoch, outputGeneration == outputEpoch, outputTask == task.id else { return }
                pendingOutput = false
                guard let source, identity(source) == captured else { return }
                switch result {
                case .success(let value):
                    outputRequestID = value.requestId
                    readingOutput = value.status == .checking
                    if value.status == .ready { output = value }
                    if !readingOutput { outputFeedback.finish(succeeded: value.status == .ready) }
                    if !readingOutput { outputIssue = value.status == .failed ? (value.issue ?? L10n.text("代理未能返回任务输出。")) : nil }
                case .failure(let error):
                    readingOutput = false
                    outputIssue = error.localizedDescription
                    outputFeedback.finish(succeeded: false)
                }
                let shouldRead = queuedOutput
                queuedOutput = false
                if shouldRead && readingOutput { readOutput(task) }
            }
        }
    }
    func stopReadingOutput() {
        outputGeneration &+= 1
        readingOutput = false
        outputFeedback.reset()
        pendingOutput = false
        queuedOutput = false
    }
    func outputIssue(for taskID: String) -> String? {
        outputTask == taskID || output?.taskId == taskID ? outputIssue : nil
    }
}
