import SwiftUI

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

/// One conversation's background tasks, owned by the visible panel: the
/// transcript's own polling never reads them. A finished task cleared from the
/// list comes back when it runs again or the list is restored.
@MainActor final class BackgroundTasksModel: ObservableObject {
    let client: RemoteClient
    let peer: String
    let runtimeID: String
    let conversationID: String
    @Published private(set) var tasks: [BackgroundTaskInfo] = []
    @Published private(set) var live: Bool?
    private(set) var managedElsewhere = false
    @Published private(set) var issue: String?
    @Published private(set) var refreshing = false
    @Published private(set) var stopping: Set<String> = []
    @Published private(set) var output: BackgroundTaskOutput?
    @Published private(set) var outputIssue: String?
    @Published private(set) var readingOutput = false
    @Published var finishedExpanded = false
    @Published private var cleared: [String: BackgroundTaskStatus] = [:]
    private var reading = false
    private var manualRefreshPending = false

    init(client: RemoteClient, peer: String, runtimeID: String, conversationID: String) {
        self.client = client; self.peer = peer; self.runtimeID = runtimeID; self.conversationID = conversationID
    }

    var listed: [BackgroundTaskInfo] { tasks.filter { !($0.status.isTerminal && cleared[$0.id] != nil) } }
    var hasCleared: Bool { tasks.contains { $0.status.isTerminal && cleared[$0.id] != nil } }
    var hasActive: Bool { tasks.contains { !$0.status.isTerminal } }
    func clearFinished() {
        for task in tasks where task.status.isTerminal { cleared[task.id] = task.status }
        finishedExpanded = false
    }
    func restoreFinished() { cleared = [:]; finishedExpanded = true }

    func follow() async {
        // Task state can change without a transcript update.
        while !Task.isCancelled {
            await reload()
            do { try await Task.sleep(for: .seconds(hasActive || live == nil ? 2 : 10)) }
            catch { return }
        }
    }

    func reload(manual: Bool = false) async {
        if reading {
            if manual { manualRefreshPending = true; refreshing = true }
            return
        }
        reading = true
        refreshing = manual
        defer { reading = false; refreshing = false; manualRefreshPending = false }
        var force = manual
        repeat {
            manualRefreshPending = false
            await read(manual: force)
            force = true
        } while manualRefreshPending
    }

    private func read(manual: Bool) async {
        do {
            let (runtime, conversation) = (runtimeID, conversationID)
            apply(try await client.application(peer, operation: .conversationRead) {
                try $0.backgroundTasks(runtimeId: runtime, conversationId: conversation, manual: manual)
            })
        } catch {
            markUnavailable()
            live = false; issue = mobileError(error)
        }
    }

    func stop(_ task: BackgroundTaskInfo) async {
        guard task.canStop, stopping.insert(task.id).inserted else { return }
        defer { stopping.remove(task.id) }
        do {
            let (runtime, conversation, id) = (runtimeID, conversationID, task.id)
            apply(try await client.application(peer, operation: .cancel) {
                try $0.stopBackgroundTask(runtimeId: runtime, conversationId: conversation, taskId: id)
            })
        } catch { issue = mobileError(error) }
    }

    /// Reads the task's output until the agent has it ready or reports why not.
    func readOutput(_ task: BackgroundTaskInfo) async {
        guard task.canReadOutput else { return }
        if output?.taskId != task.id { output = nil }
        outputIssue = nil; readingOutput = true
        defer { readingOutput = false }
        var request: String?
        let (runtime, conversation, id) = (runtimeID, conversationID, task.id)
        while !Task.isCancelled {
            do {
                let pending = request
                let value = try await client.application(peer, operation: .conversationRead) {
                    try $0.backgroundTaskOutput(runtimeId: runtime, conversationId: conversation, taskId: id, requestId: pending)
                }
                request = value.requestId
                switch value.status {
                case .ready: output = value; return
                case .failed: outputIssue = value.issue.map(L10n.diagnostic) ?? L10n.text("代理未能返回任务输出。"); return
                case .checking: try await Task.sleep(for: .seconds(1))
                }
            } catch is CancellationError {
                return
            } catch {
                outputIssue = mobileError(error); return
            }
        }
    }

    private func apply(_ value: BackgroundTaskList) {
        // A cleared task that runs again, or is replaced, is listed again.
        for task in value.tasks where cleared[task.id] != nil && !task.status.isTerminal { cleared[task.id] = nil }
        if value.live { tasks = value.tasks } else { markUnavailable(reported: value.tasks) }
        managedElsewhere = value.managedElsewhere
        live = value.live; issue = value.issue.map(L10n.diagnostic)
    }

    /// Without a live connection a running task's state is unknown and it cannot be acted on.
    private func markUnavailable(reported: [BackgroundTaskInfo] = []) {
        tasks = (reported.isEmpty ? tasks : reported).map {
            var task = $0
            if !task.status.isTerminal { task.status = .unknown }
            task.canStop = false; task.canReadOutput = false
            return task
        }
    }
}

/// The inspector's background tasks: running ones first, finished ones folded
/// below, each opening its detail with output, stop and its sub-conversation.
struct BackgroundTasksPanel: View {
    @StateObject private var model: BackgroundTasksModel
    let open: (String, Bool) -> Void
    @State private var detail: String?

    init(client: RemoteClient, peer: String, runtimeID: String, conversationID: String, open: @escaping (String, Bool) -> Void) {
        _model = StateObject(wrappedValue: BackgroundTasksModel(client: client, peer: peer, runtimeID: runtimeID, conversationID: conversationID))
        self.open = open
    }

    var body: some View {
        Group {
            if let id = detail, let task = model.tasks.first(where: { $0.id == id }) {
                BackgroundTaskDetail(task: task, model: model, open: open) { detail = nil }
            } else {
                list
            }
        }
        .task { await model.follow() }
    }

    private var list: some View {
        let listed = model.listed
        let active = listed.filter { !$0.status.isTerminal }
        let finished = listed.filter(\.status.isTerminal)
        return VStack(spacing: 0) {
            if let issue = model.issue {
                PanelNotice(title: model.live == true ? L10n.text("后台任务操作失败") : L10n.text("无法读取后台任务"), detail: issue, symbol: "exclamationmark.triangle") {
                    Task { await model.reload(manual: true) }
                }
            } else if model.managedElsewhere {
                Text(L10n.text("此会话正在其他位置运行，后台任务由那里管理。"))
                    .font(.callout).foregroundStyle(.secondary).padding()
            } else if model.live == false {
                PanelNotice(title: L10n.text("暂无实时任务状态"), detail: L10n.text("历史任务通知仍可在会话消息中查看。"), symbol: "bolt.slash", retry: nil)
            }
            List {
                ForEach(active, id: \.id) { row($0) }
                if !finished.isEmpty {
                    Section(isExpanded: $model.finishedExpanded) {
                        ForEach(finished, id: \.id) { row($0) }
                    } header: {
                        HStack {
                            Text(L10n.text("已结束（{value}）", finished.count))
                            Spacer()
                            if model.finishedExpanded {
                                Button(L10n.text("清理"), action: model.clearFinished).font(.caption).buttonStyle(.borderless)
                                    .help(L10n.text("从此列表移除已结束的任务，可恢复显示"))
                            }
                        }
                    }
                }
            }
            .listStyle(.sidebar).scrollContentBackground(.hidden)
            .overlay {
                if listed.isEmpty {
                    if model.live == nil && model.issue == nil { ProgressView(L10n.text("正在读取后台任务…")).controlSize(.small) }
                    else if model.hasCleared { PanelEmpty(title: L10n.text("已清理已结束的任务"), symbol: "checkmark.circle") }
                    else if model.issue == nil && model.live != false { PanelEmpty(title: L10n.text("没有后台任务"), symbol: "terminal") }
                }
            }
            HStack {
                if !listed.isEmpty { Text(L10n.text("{value} 个任务", listed.count)).font(.caption).foregroundStyle(.secondary) }
                Spacer()
                if model.hasCleared { Button(L10n.text("恢复显示"), action: model.restoreFinished).font(.caption) }
                Button { Task { await model.reload(manual: true) } } label: {
                    if model.refreshing { ProgressView().controlSize(.mini) } else { Image(systemName: "arrow.clockwise") }
                }
                .buttonStyle(.borderless).disabled(model.refreshing).accessibilityLabel(L10n.text("刷新后台任务")).help(L10n.text("刷新后台任务"))
            }
            .padding(.horizontal, 18).padding(.vertical, 10)
        }
        .accessibilityIdentifier("backgroundTasks")
    }

    private func row(_ task: BackgroundTaskInfo) -> some View {
        Button { detail = task.id } label: {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                statusIcon(task.status)
                VStack(alignment: .leading, spacing: 2) {
                    Text(task.title).font(.callout).lineLimit(2).foregroundStyle(.primary)
                    Text(L10n.text("{0}，{1}", task.kindLabel, task.status.label)).font(.caption)
                        .foregroundStyle(task.status == .failed ? .red : .secondary)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.caption).foregroundStyle(.tertiary)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .contextMenu {
            Button(L10n.text("查看任务"), systemImage: "doc.text.magnifyingglass") { detail = task.id }
            if let child = task.conversationId { Button(L10n.text("打开子会话"), systemImage: "arrow.up.forward.app") { open(child, false) } }
            if task.canStop {
                Button(L10n.text("停止任务"), systemImage: "stop.circle", role: .destructive) { Task { await model.stop(task) } }
                    .disabled(model.stopping.contains(task.id))
            }
        }
    }
}

@ViewBuilder private func statusIcon(_ status: BackgroundTaskStatus) -> some View {
    switch status {
    case .running, .stopping: ProgressView().controlSize(.mini).frame(width: 14)
    case .completed: Image(systemName: "checkmark.circle").foregroundStyle(.green).frame(width: 14)
    case .failed: Image(systemName: "exclamationmark.circle").foregroundStyle(.red).frame(width: 14)
    case .cancelled: Image(systemName: "stop.circle").foregroundStyle(.secondary).frame(width: 14)
    case .unknown: Image(systemName: "questionmark.circle").foregroundStyle(.secondary).frame(width: 14)
    }
}

private struct BackgroundTaskDetail: View {
    let task: BackgroundTaskInfo
    @ObservedObject var model: BackgroundTasksModel
    let open: (String, Bool) -> Void
    let back: () -> Void
    @State private var refresh = 0

    private var output: BackgroundTaskOutput? { model.output?.taskId == task.id ? model.output : nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Button(action: back) { Label(L10n.text("返回列表"), systemImage: "chevron.backward") }
                    .labelStyle(.iconOnly).buttonStyle(.borderless).keyboardShortcut("[", modifiers: .command).help(L10n.text("返回列表（⌘[）"))
                Spacer()
                if model.readingOutput { ProgressView().controlSize(.mini) }
                if task.canReadOutput {
                    Button { refresh += 1 } label: { Image(systemName: "arrow.clockwise") }
                        .buttonStyle(.borderless).disabled(model.readingOutput).accessibilityLabel(L10n.text("刷新任务输出")).help(L10n.text("刷新任务输出"))
                }
                if task.canStop {
                    Button(L10n.text("停止任务"), role: .destructive) { Task { await model.stop(task) } }
                        .buttonStyle(.bordered).controlSize(.small).disabled(model.stopping.contains(task.id))
                }
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
            VStack(alignment: .leading, spacing: 4) {
                Text(task.title).font(.headline).lineLimit(3).textSelection(.enabled)
                HStack(spacing: 6) {
                    statusIcon(task.status)
                    Text(L10n.text("{0}，{1}", task.kindLabel, task.status.label)).foregroundStyle(task.status == .failed ? .red : .secondary)
                }.font(.callout)
                if let child = task.conversationId {
                    Button(L10n.text("打开子会话"), systemImage: "arrow.up.forward.app") { open(child, false) }.font(.callout).buttonStyle(.borderless)
                }
            }
            .padding(.horizontal, 16).padding(.bottom, 10)
            Divider()
            ScrollView {
                Group {
                    if let issue = model.outputIssue {
                        Label(issue, systemImage: "exclamationmark.triangle").foregroundStyle(.secondary)
                    } else if let output {
                        Text(output.text.isEmpty ? L10n.text("暂时没有输出。") : output.text)
                            .font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    } else if task.canReadOutput {
                        ProgressView(L10n.text("正在读取输出…")).controlSize(.small)
                    } else {
                        Text(task.status == .unknown ? L10n.text("无法确认任务仍在运行，当前没有可读取的输出。") : L10n.text("代理尚未提供此任务的输出。"))
                            .foregroundStyle(.secondary)
                    }
                }
                .font(.callout).frame(maxWidth: .infinity, alignment: .leading).padding(16)
            }
            if output?.truncated == true {
                Text(L10n.text("输出已截取，完整内容请在原生工具中查看")).font(.caption).foregroundStyle(.secondary).padding(.horizontal, 16).padding(.vertical, 8)
            }
        }
        .task(id: "\(task.id)|\(task.canReadOutput)|\(refresh)") { await model.readOutput(task) }
    }
}

/// A notice at the top of a panel, with a retry where one helps.
private struct PanelNotice: View {
    let title: String
    let detail: String
    let symbol: String
    let retry: (() -> Void)?
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: symbol).foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.callout.weight(.semibold))
                Text(detail).font(.caption).foregroundStyle(.secondary).lineLimit(4)
            }
            Spacer(minLength: 0)
            if let retry { Button(L10n.text("重试"), action: retry).font(.caption).buttonStyle(.borderless) }
        }
        .padding(12)
        .background(Color(.tertiarySystemFill), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .padding(.horizontal, 14).padding(.vertical, 6)
    }
}
