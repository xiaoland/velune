import SwiftUI

enum ProblemRecoveryButton: Equatable {
    case reloadList
    case refresh
    case conversation(String)
    case settings(String, redetect: Bool)

    var label: String {
        switch self {
        case .reloadList: L10n.text("重新读取会话列表")
        case .refresh: L10n.text("刷新")
        case .conversation: L10n.text("查看会话")
        case .settings(_, let redetect):
            redetect ? L10n.text("打开设置并重新检测") : L10n.text("打开设置")
        }
    }

    var rowID: String {
        switch self {
        case .reloadList: "recovery:reload-list"
        case .refresh: "recovery:refresh"
        case .conversation(let id): "recovery:conversation:" + id
        case .settings(let id, _): "recovery:settings:" + id
        }
    }
}

func problemRecoveryButtons(_ recovery: [RecoveryAction], listRead: Bool, canUsePeer: Bool,
                            settings: [String: Bool] = [:]) -> [ProblemRecoveryButton] {
    guard canUsePeer else { return [] }
    var buttons: [ProblemRecoveryButton] = []
    var conversations = Set<String>()
    var settingsTargets = Set<String>()
    var refresh = false
    for action in recovery {
        switch action {
        case .retry where listRead, .refresh, .reconnect:
            refresh = true
        case .viewConversation(let id), .stopWork(let id):
            if conversations.insert(id).inserted { buttons.append(.conversation(id)) }
        case .openSettings(let target):
            if let redetect = settings[target], settingsTargets.insert(target).inserted {
                buttons.append(.settings(target, redetect: redetect))
            }
        case .retry, .copyDiagnostics, .signIn:
            break
        }
    }
    if refresh { buttons.append(listRead ? .reloadList : .refresh) }
    return buttons
}

struct AppProblem: Identifiable {
    enum Origin: Equatable {
        case device(String)
        case conversation(ConversationTarget)

        var peer: String {
            switch self {
            case .device(let peer): peer
            case .conversation(let target): target.peer
            }
        }
    }

    let id = UUID()
    var occurredAt = Date()
    /// How many times the same failure came back, merged into this entry.
    var count = 1
    let source: String
    let origin: Origin?
    let listRead: Bool
    var recoveredAt: Date?
    let context: String
    /// Rendered on each read, so the diagnostic follows the interface
    /// language chosen after the failure was recorded.
    var describe: () -> String
    var detail: String { describe() }
    var userFacing: UserFacing? = nil
    /// What makes two failures the same problem: everything but the
    /// operation id, which is new on every attempt.
    let signature: String
    // The core names the operation; its generic fallback "操作" yields to the caller's label.
    var title: String {
        if let title = userFacing?.title, title.template != "操作" { return L10n.text(title) }
        return L10n.text(source)
    }
    var explanation: String? { userFacing.map { L10n.text($0.explanation) } }
    var subtitle: String {
        let label = L10n.text(source)
        return ([title.contains(label) ? nil : label, context.isEmpty ? nil : context] as [String?]).compactMap { $0 }.joined(separator: L10n.text("，"))
    }
    var diagnostic: String {
        L10n.text("时间：{0}\n操作：{1}\n位置：{2}\n{3}", occurredAt.formatted(), title, context,
                  ([explanation, detail] as [String?]).compactMap { $0 }.joined(separator: "\n"))
    }
}

@MainActor
final class ProblemStore: ObservableObject {
    static let shared = ProblemStore()
    @Published private(set) var items: [AppProblem] = []
    private static let limit = 200
    var pendingCount: Int { items.count { $0.recoveredAt == nil } }

    func record(_ error: Error, source: String, context: String = "", origin: AppProblem.Origin? = nil, listRead: Bool = false) {
        var copy: UserFacing?
        var describe = { mobileError(error) }
        if case .Diagnostic(_, let code, let phase, let operation, _, let failureClass, let userFacing)? = error as? BindingError {
            describe = {
                mobileError(error) + L10n.text("\n类别：{0}\n代码：{1}\n阶段：{2}\n操作编号：{3}", failureClass, code, phase, operation)
            }
            copy = userFacing
        }
        // Each retry carries a new operation id; the rest says whether it is the same failure.
        let signature: String = switch error as? BindingError {
        case .Diagnostic(let detail, let code, let phase, _, _, let failureClass, _)?: [detail, "\(failureClass)", code, phase].joined(separator: "\n")
        default: String(describing: error)
        }
        record(describe, source: source, context: context, signature: signature, origin: origin, listRead: listRead, userFacing: copy)
    }

    @discardableResult
    func record(_ failure: Failure, userFacing: UserFacing? = nil, source: String, context: String = "", origin: AppProblem.Origin? = nil,
                listRead: Bool = false) -> AppProblem {
        let failureClass = classifyFailure(failure: failure)
        return record({
            [
                L10n.diagnostic(failure.message),
                L10n.text("类别：{value}", failureClass),
                L10n.text("代码：{value}", failure.code),
                L10n.text("阶段：{value}", failure.phase),
            ].joined(separator: "\n")
        }, source: source, context: context, signature: [failure.message, "\(failureClass)", failure.code, failure.phase].joined(separator: "\n"),
           origin: origin, listRead: listRead, userFacing: userFacing ?? failureUserFacing(failure: failure))
    }

    /// A failure that keeps coming back while a device is unreachable (each
    /// retry carries a new operation id) stays one entry: it moves to the
    /// top with its latest time and detail and counts the repeats, as the
    /// Mac merges an unresolved problem of the same activity.
    @discardableResult
    func record(_ detail: String, source: String, context: String = "", origin: AppProblem.Origin? = nil, userFacing: UserFacing? = nil) -> AppProblem {
        record({ detail }, source: source, context: context, signature: detail, origin: origin, listRead: false, userFacing: userFacing)
    }

    @discardableResult
    private func record(_ describe: @escaping () -> String, source: String, context: String, signature: String, origin: AppProblem.Origin?,
                        listRead: Bool, userFacing: UserFacing?) -> AppProblem {
        let signature = source + "\n" + context + "\n" + signature
        if let index = items.firstIndex(where: { $0.signature == signature && $0.origin == origin && $0.listRead == listRead && $0.recoveredAt == nil }) {
            var problem = items.remove(at: index)
            problem.count += 1
            problem.occurredAt = .now
            problem.describe = describe
            problem.userFacing = userFacing ?? problem.userFacing
            items.insert(problem, at: 0)
            return problem
        }
        let problem = AppProblem(source: source, origin: origin, listRead: listRead, context: context, describe: describe, userFacing: userFacing, signature: signature)
        items.insert(problem, at: 0)
        if items.count > Self.limit { items.removeLast(items.count - Self.limit) }
        return problem
    }
    func recover(source: String, origin: AppProblem.Origin?, through: Date, context: String? = nil) {
        var next = items
        var changed = false
        for i in next.indices where next[i].source == source && next[i].origin == origin
            && (context == nil || next[i].context == context)
            && next[i].recoveredAt == nil && next[i].occurredAt <= through {
            next[i].recoveredAt = .now
            changed = true
        }
        if changed { items = next }
    }
    func clear(_ id: UUID) { items.removeAll { $0.id == id } }
    func clearAll() { items.removeAll() }
}

@MainActor
final class RecoveryProblems: ObservableObject {
    private let client = RemoteClient()
    @Published private(set) var recoveries: [String: [DetachedRecoveryProblem]] = [:]
    @Published private(set) var devices: [DeviceContact] = []
    @Published private(set) var failures: [String: String] = [:]
    @Published private(set) var directoryFailure: String?
    @Published private(set) var discarding = false

    struct Selection {
        let peer: String
        let entry: DetachedRecoveryProblem
    }

    @Published private var loading = false
    var busy: Bool { loading || discarding }

    func load() async {
        guard !discarding, !loading else { return }
        loading = true
        defer { loading = false }
        do {
            devices = try await client.service { try $0.readState() }.contacts
                .filter { contact in
                    guard contact.hostsSessions, !contact.paused, case .confirmed = contact.confirmation else { return false }
                    return true
                }
            directoryFailure = nil
        } catch {
            directoryFailure = mobileError(error)
            return
        }
        recoveries = [:]
        failures = [:]
        let client = client
        await withTaskGroup(of: (String, Result<[DetachedRecoveryProblem], Error>).self) { group in
            for device in devices {
                let peer = device.peerId
                group.addTask {
                    do {
                        return (peer, .success(try await client.application(peer, operation: .conversationRead) {
                            try $0.listDetachedRecoveryProblems()
                        }))
                    } catch { return (peer, .failure(error)) }
                }
            }
            for await (peer, result) in group {
                guard !Task.isCancelled else { return }
                switch result {
                case .success(let entries): recoveries[peer] = entries
                case .failure(let error): failures[peer] = mobileError(error)
                }
            }
        }
    }

    func discard(_ recovery: Selection) {
        guard !loading, !discarding else { return }
        discarding = true
        let id = recovery.entry.recoveryId
        Task {
            defer { discarding = false }
            do {
                try await client.application(recovery.peer, operation: .conversationWrite) {
                    try $0.discardDetachedRecovery(recoveryId: id)
                }
                recoveries[recovery.peer]?.removeAll { $0.recoveryId == id }
                failures[recovery.peer] = nil
            } catch { failures[recovery.peer] = mobileError(error) }
        }
    }
}

struct ProblemsView: View {
    @ObservedObject var store = ProblemStore.shared
    @Environment(\.dismiss) private var dismiss
    @StateObject private var recoveryProblems = RecoveryProblems()
    @State private var pendingDiscard: RecoveryProblems.Selection?

    var body: some View {
        NavigationStack {
            List {
                if let failure = recoveryProblems.directoryFailure { Text(failure).foregroundStyle(.secondary) }
                ForEach(recoveryProblems.devices, id: \.peerId) { device in
                    let entries = recoveryProblems.recoveries[device.peerId, default: []]
                    let failure = recoveryProblems.failures[device.peerId]
                    if !entries.isEmpty || failure != nil {
                        Section(L10n.text("{value} 的轮次恢复", device.name)) {
                            if let failure { Text(failure).foregroundStyle(.secondary) }
                            ForEach(entries, id: \.recoveryId) { entry in
                                VStack(alignment: .leading, spacing: 6) {
                                    Label(L10n.text("无法恢复远端轮次"), systemImage: "exclamationmark.triangle").font(.headline)
                                    Text(L10n.diagnostic(entry.detail))
                                    Text(L10n.text("会话：{0}\n代理：{1}", entry.conversationId, entry.runtimeId))
                                        .font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                                    Button(L10n.text("放弃恢复"), role: .destructive) {
                                        pendingDiscard = RecoveryProblems.Selection(peer: device.peerId, entry: entry)
                                    }.buttonStyle(.borderless).disabled(recoveryProblems.busy)
                                }
                            }
                        }
                    }
                }
                ForEach(store.items) { problem in
                    NavigationLink {
                        ProblemDetailView(problem: problem)
                    } label: {
                        HStack(alignment: .top, spacing: 12) {
                            Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange).padding(.top, 2)
                            VStack(alignment: .leading, spacing: 5) {
                                HStack {
                                    Text(problem.title).font(.headline)
                                    Spacer()
                                    if problem.count > 1 { Text("×\(problem.count)").font(.caption.monospacedDigit()).foregroundStyle(.secondary) }
                                    Text(problem.occurredAt, format: .dateTime.hour().minute()).font(.caption).foregroundStyle(.secondary)
                                }
                                if let explanation = problem.explanation { Text(explanation).font(.callout).lineLimit(2) }
                                if !problem.subtitle.isEmpty { Text(problem.subtitle).font(.callout).foregroundStyle(.secondary).lineLimit(2) }
                            }
                        }.padding(.vertical, 6)
                    }
                    .swipeActions { Button(L10n.text("清除"), role: .destructive) { store.clear(problem.id) } }
                    .contextMenu { Button(L10n.text("复制诊断"), systemImage: "doc.on.doc") { UIPasteboard.general.string = problem.diagnostic } }
                }
            }
            .overlay {
                if store.items.isEmpty && recoveryProblems.recoveries.values.allSatisfy(\.isEmpty) && recoveryProblems.failures.isEmpty && recoveryProblems.directoryFailure == nil {
                    ContentUnavailableView(L10n.text("没有问题"), systemImage: "checkmark.circle").allowsHitTesting(false)
                }
            }
            .task { await recoveryProblems.load() }
            .refreshable { await recoveryProblems.load() }
            .alert(L10n.text("放弃恢复？"), isPresented: Binding(
                get: { pendingDiscard != nil },
                set: { if !$0 { pendingDiscard = nil } }
            ), presenting: pendingDiscard) { recovery in
                Button(L10n.text("取消"), role: .cancel) {}
                Button(L10n.text("放弃恢复"), role: .destructive) { recoveryProblems.discard(recovery) }
            } message: { _ in
                Text(L10n.text("Velune 将停止尝试恢复这一轮。已有会话、消息和草稿会保留。"))
            }
            .navigationTitle(L10n.text("问题"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { Button(L10n.text("全部清除")) { store.clearAll() }.disabled(store.items.isEmpty) }
                ToolbarItem(placement: .confirmationAction) { Button(L10n.text("完成")) { dismiss() }.keyboardShortcut(.cancelAction) }
            }
        }
    }
}

private struct ProblemDetailView: View {
    let problem: AppProblem
    @State private var copied = false
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(problem.title).font(.title2.weight(.semibold))
                if !problem.subtitle.isEmpty { Text(problem.subtitle).foregroundStyle(.secondary) }
                Text(problem.count > 1 ? L10n.text("{0}，共 {1} 次", problem.occurredAt.formatted(), problem.count) : problem.occurredAt.formatted()).font(.caption).foregroundStyle(.secondary)
                if let explanation = problem.explanation { Text(explanation) }
                Divider()
                if problem.explanation != nil { Text(L10n.text("诊断详情")).font(.caption.weight(.medium)).foregroundStyle(.secondary) }
                Text(problem.detail).font(.callout.monospaced()).frame(maxWidth: .infinity, alignment: .leading)
            }.textSelection(.enabled).padding(20)
        }
        .navigationTitle(L10n.text("问题详情")).navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(copied ? L10n.text("已复制") : L10n.text("复制诊断")) {
                    UIPasteboard.general.string = problem.diagnostic; copied = true
                }
            }
            ToolbarItem(placement: .bottomBar) {
                Button(L10n.text("清除此条问题"), role: .destructive) { ProblemStore.shared.clear(problem.id); dismiss() }
            }
        }
    }
}

struct ProblemsButton: View {
    @ObservedObject var store = ProblemStore.shared
    @State private var presented = false
    var body: some View {
        Button { presented = true } label: {
            HStack { Image(systemName: "exclamationmark.triangle"); Text(store.pendingCount == 0 ? L10n.text("问题") : L10n.text("问题（{value}）", store.pendingCount)) }
        }
        .tint(store.pendingCount == 0 ? .secondary : .orange)
        .labelStyle(.titleAndIcon)
        .sheet(isPresented: $presented) { ProblemsView() }
    }
}
