import AppKit
import VeluneBindings

struct TerminationConfirmation: Equatable {
    enum Action: Equatable {
        case cancel, cancelQuit, wait, stop, restart, retry

        var title: String {
            switch self {
            case .cancel: L10n.text("取消")
            case .cancelQuit: L10n.text("取消退出")
            case .wait: L10n.text("完成后退出")
            case .stop: L10n.text("仍然退出")
            case .restart: L10n.text("停止并在重开后恢复")
            case .retry: L10n.text("重试退出")
            }
        }
    }

    let title: String
    struct Row: Equatable {
        let title: String
        let statusParts: [String]
        let symbol: String

        var status: String { statusParts.joined(separator: L10n.text("，")) }
    }

    let summary: String
    let rows: [Row]
    let actions: [Action]

    // The command-line helper gets the same consequences, without AppKit layout.
    var detail: String {
        ([summary] + rows.map { [$0.title, $0.status].filter { !$0.isEmpty }.joined(separator: " — ") })
            .joined(separator: "\n")
    }

    init?(impact: ShutdownImpact?, unsaved: [String]) {
        let impact = impact ?? ShutdownImpact(stoppingWorkCount: 0, resumableStoppingWorkCount: 0,
            nonRestorableStoppingQueuedMessageCount: 0, detachingWorkCount: 0,
            detachingQueuedMessageCount: 0, detachingPendingInteractionCount: 0)
        let blocker = impact.blockingFailure
        // The core also counts sessions whose only activity is an operation that must finish.
        let pending = Set(impact.affectedWork.filter { $0.kind == .pendingOperation }.map(\.id))
        let stoppable = Set(impact.affectedWork.filter { $0.kind != .pendingOperation && $0.kind != .queuedInput }.map(\.id))
        let stopping = max(0, Int(impact.stoppingWorkCount) - pending.subtracting(stoppable).count)
        let resumable = impact.resumableStoppingWorkCount
        let queued = impact.stoppingQueuedMessageCount
        let remoteQueued = impact.detachingQueuedMessageCount
        let remoteRequests = impact.detachingPendingInteractionCount
        // Requests a paired device is waiting on are cut off by quitting, so they need a decision too.
        let hasWork = stopping > 0 || queued > 0 || remoteQueued > 0 || remoteRequests > 0
        guard hasWork || !unsaved.isEmpty else { return nil }

        title = L10n.text("退出 Velune？")
        actions = hasWork ? [.wait, .cancel, .stop] + (resumable > 0 ? [.restart] : []) : [.cancel, .stop]
        rows = Self.rows(for: impact.affectedWork)
        var details: [String] = []
        if stopping > 0 {
            details.append(Self.stoppingSummary(impact, count: stopping))
        }
        if blocker != nil {
            details.append(L10n.text("退出前会先等待受保护的操作完成。"))
        }
        if queued > 0 {
            details.append(L10n.text("仍然退出会放弃 {value} 条本机排队消息。", queued))
        }
        if !unsaved.isEmpty {
            details.append(L10n.text("退出将放弃对{value}的修改。", unsaved.joined(separator: L10n.text("和"))))
        }
        if resumable > 0 {
            details.append(L10n.text("选择「停止并在重开后恢复」，下次打开 Velune 时会尝试自动恢复其中 {value} 项。", resumable))
            if stopping > Int(resumable) {
                let unavailable = L10n.text("其余 {value} 项工作", stopping - Int(resumable))
                details.append(L10n.text("{value}无法自动恢复，例如登录、等待审批或当前无法接续的会话。", unavailable))
            }
            if impact.nonRestorableStoppingQueuedMessageCount > 0 {
                details.append(L10n.text("有 {value} 条排队消息在重开后无法恢复。", impact.nonRestorableStoppingQueuedMessageCount))
            }
        }
        if impact.detachingWorkCount > 0 {
            details.append(L10n.text("{value} 项远端工作会继续运行，Velune 将断开连接。", impact.detachingWorkCount))
        }
        if remoteQueued > 0 {
            details.append(L10n.text("远端会话有 {value} 条排队消息，退出后不会自动发送。", remoteQueued))
        }
        if remoteRequests > 0 {
            details.append(L10n.text("远端会话有 {value} 项等待回复的请求（例如审批），退出会断开它们，重新打开 Velune 后才能继续处理。", remoteRequests))
        }
        summary = details.joined(separator: "\n")
    }

    init(title: String, detail: String, actions: [Action]) {
        self.title = title
        summary = detail
        rows = []
        self.actions = actions
    }

    /// Informational notice for a quit that only waits on operations which must finish safely.
    init(waitingFor impact: ShutdownImpact) {
        title = L10n.text("Velune 将在操作完成后退出")
        rows = Self.rows(for: impact.affectedWork)
        var lines: [String] = []
        if let blocker = impact.blockingFailure { lines.insert(Self.diagnostic(blocker.message), at: 0) }
        lines.append(L10n.text("完成后会自动退出，无需再次操作。"))
        summary = lines.joined(separator: "\n")
        actions = [.cancelQuit]
    }

    static func diagnostic(_ message: String) -> String {
        message.components(separatedBy: "\n").map(L10n.diagnostic).joined(separator: "\n")
    }

    /// Count concrete activities only when they fully describe the affected sessions.
    /// Queued input and remote work have their own consequences below the summary.
    private static func stoppingSummary(_ impact: ShutdownImpact, count: Int) -> String {
        let fallback = L10n.text("退出将停止 {value} 项本机工作。", count)
        // Recovery and detachment are counted per session, not per terminal.
        // Keep the same unit when the summary compares these counts.
        guard impact.resumableStoppingWorkCount == 0, impact.detachingWorkCount == 0 else { return fallback }
        let local = impact.affectedWork.filter { $0.session?.detaches != true && $0.kind != .queuedInput }
        guard Set(local.map(\.id)).count == count else { return fallback }
        var turns = 0
        var terminals = 0
        for item in local {
            switch item.kind {
            case .turn: turns += 1
            case .backgroundTask:
                guard let number = item.session?.terminalCount, number > 0 else { return fallback }
                terminals += Int(number)
            default: return fallback
            }
        }
        var parts: [String] = []
        if turns > 0 {
            let mcp = local.allSatisfy { $0.kind != .turn || $0.session?.turnSource == .collaboration }
            if mcp {
                parts.append(turns == 1 ? L10n.text("1 个 MCP 轮次") : L10n.text("{value} 个 MCP 轮次", turns))
            } else {
                parts.append(turns == 1 ? L10n.text("1 个轮次") : L10n.text("{value} 个轮次", turns))
            }
        }
        if terminals > 0 { parts.append(terminalLabel(terminals)) }
        return L10n.text("将停止 {value}。", parts.joined(separator: L10n.text(" 和 ")))
    }

    private static func terminalLabel(_ count: Int) -> String {
        count == 1 ? L10n.text("1 个后台终端") : L10n.text("{value} 个后台终端", count)
    }

    private static func rows(for work: [ShutdownWork]) -> [Row] {
        // One session contributes at most one row, even when a turn, terminal
        // and approval all depend on it. A login is not a session.
        struct Key: Hashable {
            let id: String
            let login: Bool
            let handoff: Bool
        }
        var order: [Key] = []
        var groups: [Key: [ShutdownWork]] = [:]
        for item in work {
            let key = Key(id: item.id, login: item.kind == .login, handoff: item.kind == .handoff)
            if groups[key] == nil { order.append(key) }
            groups[key, default: []].append(item)
        }
        let multipleAgents = Set(work.compactMap { $0.session?.runtimeName }).count > 1
        return order.compactMap { key -> Row? in
            guard let group = groups[key], let first = group.first else { return nil }
            var parts: [String] = []
            if multipleAgents || first.title == nil, let name = first.session?.runtimeName, !name.isEmpty {
                parts.append(name)
            }
            for item in group {
                let label = status(item)
                if !parts.contains(label) { parts.append(label) }
                if item.session?.turnSource == .previousCollaboration {
                    parts.append(L10n.text("MCP 轮次已结束"))
                }
            }
            if first.session?.detaches == true { parts.append(L10n.text("远端继续运行")) }
            if first.session?.resumable == true { parts.append(L10n.text("可尝试恢复")) }
            let name = group.compactMap(\.title).map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .first { !$0.isEmpty }
            let title = name ?? parts.removeFirst()
            let symbol: String
            switch first.kind {
            case .turn: symbol = "text.bubble"
            case .backgroundTask: symbol = "terminal"
            case .pendingOperation: symbol = "hourglass"
            case .interaction: symbol = "questionmark.bubble"
            case .queuedInput: symbol = "clock"
            case .login: symbol = "person.crop.circle"
            case .handoff: symbol = "arrow.triangle.2.circlepath"
            }
            return Row(title: title, statusParts: parts, symbol: symbol)
        }
    }

    private static func status(_ work: ShutdownWork) -> String {
        switch work.kind {
        case .turn:
            switch work.session?.turnSource {
            case .scheduled: return L10n.text("定时任务发起的轮次")
            case .collaboration: return L10n.text("MCP 轮次进行中")
            case .previousCollaboration, nil: return L10n.text("正在运行的轮次")
            }
        case .backgroundTask:
            if let count = work.session?.terminalCount, count > 0 {
                return terminalLabel(Int(count))
            }
            return L10n.text("正在运行的后台任务")
        case .pendingOperation: return L10n.text("等待运行时回执")
        case .interaction: return L10n.text("等待回复的请求")
        case .queuedInput: return L10n.text("排队消息")
        case .login: return L10n.text("正在登录")
        case .handoff: return L10n.text("正在交接会话")
        }
    }
}
