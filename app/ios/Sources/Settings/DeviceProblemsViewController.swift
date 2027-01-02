import UIKit

/// Also usable from Settings before a workspace exists.
final class DeviceProblemsViewController: DeviceSettingsListController {
    private let store: ProblemStore
    private let windowStore: WindowStore?
    private let browsers: DeviceLists?
    private let selected: String?
    private let remoteSelection: RecoveryProblems.Selection?
    private let recovery: RecoveryProblems
    private var recoveryRows: [String: RecoveryProblems.Selection] = [:]
    private var read: Task<Void, Never>?
    private var readAction: String?
    private var retryFailure: String?
    private lazy var clearAllItem = UIBarButtonItem(title: L10n.text("全部清除"), primaryAction: UIAction { [weak self] _ in
        guard let self else { return }
        let seen = self.store.items
        self.confirm(L10n.text("清除本机问题记录？"), message: L10n.text("将删除此设备上的诊断记录。"),
                     action: L10n.text("全部清除")) { self.store.clearAll(seen) }
    })

    var openConversation: ((ConversationTarget) -> Void)?
    var openDevice: ((String) -> Void)?

    init(windowStore: WindowStore? = nil, browsers: DeviceLists? = nil, selected: String? = nil, remote: RecoveryProblems.Selection? = nil,
         recovery: RecoveryProblems? = nil, store: ProblemStore? = nil) {
        self.store = store ?? .shared
        self.windowStore = windowStore
        self.browsers = browsers
        self.selected = selected
        self.remoteSelection = remote
        self.recovery = recovery ?? RecoveryProblems()
        super.init(nibName: nil, bundle: nil)
        title = self.selected == nil && remote == nil ? L10n.text("问题") : L10n.text("问题详情")
    }

    required init?(coder: NSCoder) { fatalError() }
    deinit { read?.cancel() }

    override func viewDidLoad() {
        super.viewDidLoad()
        store.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        windowStore?.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        browsers?.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        recovery.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        if selected == nil && remoteSelection == nil {
            let refresh = UIRefreshControl()
            refresh.addAction(UIAction { [weak self] _ in self?.reload() }, for: .valueChanged)
            list.refreshControl = refresh
            reload()
            navigationItem.rightBarButtonItems = (navigationItem.rightBarButtonItems ?? []) + [clearAllItem]
        }
        refreshRows()
    }

    private func reload() {
        guard read == nil else { return }
        read = Task { [weak self, recovery] in
            await self?.store.reload()
            await recovery.load()
            self?.read = nil
            self?.list.refreshControl?.endRefreshing()
        }
    }

    private var problem: AppProblem? { store.items.first { $0.id == selected } }

    override func sections() -> [(String, [Row])] {
        if selected != nil { return details() }
        if let remoteSelection { return remoteDetails(remoteSelection) }
        clearAllItem.isHidden = store.items.isEmpty
        recoveryRows.removeAll(keepingCapacity: true)
        var remote: [Row] = []
        if let failure = recovery.directoryFailure { remote.append(Row(id: "directory", title: failure)) }
        if let failure = store.storageFailure { remote.append(Row(id: "problem-storage", title: failure)) }
        for device in recovery.devices {
            let peer = device.peerId
            if let failure = recovery.failures[peer] {
                remote.append(Row(id: "failure:" + peer, title: device.name, detail: failure))
            }
            for entry in recovery.recoveries[peer, default: []] {
                let id = peer + ":" + entry.recoveryId
                recoveryRows[id] = .init(peer: peer, entry: entry)
                remote.append(Row(id: id, title: L10n.text("无法恢复远端轮次"), detail: device.name, disclosure: true))
            }
        }
        let pending = store.items.filter { $0.isOpen }.map(recordRow)
        let history = store.items.filter { !$0.isOpen }.map(recordRow)
        let empty = pending.isEmpty && remote.isEmpty && history.isEmpty
        return [(L10n.text("轮次恢复"), remote),
                (L10n.text("待处理"), empty && !recovery.busy ? [Row(id: "empty", title: L10n.text("没有问题"))] : pending),
                (L10n.text("历史记录"), history)]
    }

    private func recordRow(_ problem: AppProblem) -> Row {
        Row(id: problem.id, title: problem.title,
            detail: [problem.explanation, problem.subtitle, problem.occurredAt.formatted(), problem.count > 1 ? L10n.text("共 {value} 次", problem.count) : ""]
                .filter { !$0.isEmpty }.joined(separator: "\n"),
            disclosure: true, menu: true)
    }

    private func details() -> [(String, [Row])] {
        guard let problem else { return [("", [Row(id: "empty", title: L10n.text("此条问题已清除"))])] }
        let status = problem.record.status == .recovered ? (problem.recoveredAt.map { L10n.text("已于 {value} 恢复", $0.formatted()) } ?? problem.stateText) : problem.stateText
        let buttons = recoveryButtons(for: problem)
        var operations: [Row] = []
        switch problem.origin {
        case .conversation(let peer, let id, _) where canOpen(peer) && !buttons.contains(.conversation(id)):
            operations.append(Row(id: "origin", title: L10n.text("打开来源会话"), action: true))
        case .device(let peer) where openDevice != nil && windowStore?.directory.state?.contacts.contains(where: { $0.peerId == peer && $0.hostsSessions }) == true:
            operations.append(Row(id: "origin", title: L10n.text("查看设备详情"), action: true))
        default: break
        }
        if canRetry(problem) {
            var row = Row(id: "retry", title: L10n.text("重试"), enabled: read == nil, action: true)
            row.busy = readAction == row.id
            operations.append(row)
        }
        operations += buttons.map { button in
            var row = Row(id: button.rowID, title: button.label, enabled: read == nil, action: true)
            row.busy = readAction == row.id
            return row
        }
        if let retryFailure { operations.append(Row(id: "error", title: retryFailure)) }
        return [(status, [Row(id: "summary", title: problem.title,
                              detail: [problem.explanation, problem.subtitle, problem.firstOccurredAt.formatted(), problem.count > 1 ? L10n.text("末次发生") + " " + problem.occurredAt.formatted() : ""].filter { !$0.isEmpty }.joined(separator: "\n"))]),
                ("", operations),
                (L10n.text("诊断"), [
                    Row(id: "diagnostic", title: problem.detail),
                    Row(id: "copy", title: L10n.text("复制诊断"), action: true),
                    Row(id: "clear", title: L10n.text("清除此条问题"), action: true),
                ])]
    }

    private func remoteDetails(_ selection: RecoveryProblems.Selection) -> [(String, [Row])] {
        let peer = selection.peer
        let entry = selection.entry
        let device = recovery.devices.first(where: { $0.peerId == peer })?.name ?? peer
        let pending = recovery.recoveries[peer]?.contains(where: { $0.recoveryId == entry.recoveryId }) == true
        var operations: [Row] = []
        if canOpen(peer) {
            var row = Row(id: "remoteOrigin", title: L10n.text("打开来源会话"), enabled: read == nil, action: true)
            row.busy = readAction == row.id
            operations.append(row)
        }
        if pending {
            var row = Row(id: "discard", title: L10n.text("放弃恢复"), enabled: !recovery.busy, action: true)
            row.busy = recovery.discarding
            operations.append(row)
        }
        if let failure = retryFailure ?? recovery.failures[peer] { operations.append(Row(id: "error", title: failure)) }
        return [(pending ? L10n.text("待处理") : L10n.text("恢复记录已移除"), [
                    Row(id: "summary", title: L10n.text("无法恢复远端轮次"), detail: device),
                ]),
                ("", operations),
                (L10n.text("诊断"), [
                    Row(id: "diagnostic", title: L10n.diagnostic(entry.detail), detail: L10n.text("会话：{0}\n代理：{1}", entry.conversationId, entry.runtimeId)),
                    Row(id: "copyRemote", title: L10n.text("复制诊断"), action: true),
                ])]
    }

    private func canOpen(_ peer: String) -> Bool {
        openConversation != nil && windowStore?.directory.peers.contains(where: { $0.peerId == peer }) == true
    }

    private func recoveryButtons(for problem: AppProblem) -> [ProblemRecoveryButton] {
        guard problem.isOpen, let peer = problem.origin?.peer, windowStore?.directory.isConnected(peer) == true else { return [] }
        let browser = browsers?.browser(peer)
        var settings: [String: Bool] = [:]
        if let browser, !browser.isPreview {
            for runtime in browser.runtimes {
                guard let issue = browser.problem(runtime.id) else { continue }
                settings[runtime.id] = issue.field.map { browser.supportsExecutableDiscovery(runtime, field: $0) } ?? false
            }
        }
        return problemRecoveryButtons(problem.userFacing.recovery, listRead: problem.listRead, canUsePeer: true,
                                      settings: settings).filter { button in
            switch button {
            case .conversation: canOpen(peer)
            case .settings: navigationController != nil
            case .reloadList: browser?.isPreview == false
            case .refresh: browser?.isPreview == false && !conversationRead(problem)
            }
        }
    }

    private func recover(_ button: ProblemRecoveryButton, peer: String) {
        guard read == nil else { return }
        retryFailure = nil
        switch button {
        case .conversation(let id):
            readAction = button.rowID
            openListedConversation(id, peer: peer)
        case .settings(let id, let redetect):
            guard let browser = browsers?.browser(peer) else { return }
            navigationController?.pushViewController(
                DeviceExecutableViewController(browser: browser, name: browser.runtimeName(id), runtimeID: id, redetect: redetect), animated: true)
        case .reloadList, .refresh:
            guard let browser = browsers?.browser(peer) else { return }
            readAction = button.rowID
            read = Task { [weak self] in
                defer { self?.read = nil; self?.readAction = nil; self?.scheduleRefresh() }
                await browser.refresh()
                if browser.failed {
                    self?.retryFailure = self?.store.items.first {
                        $0.source == "刷新会话列表" && $0.origin == .device(peer) && $0.isOpen
                    }?.detail
                }
            }
            refreshRows()
        }
    }

    private func openListedConversation(_ id: String, peer: String) {
        guard read == nil, canOpen(peer), let windowStore else { return }
        retryFailure = nil
        read = Task { [weak self] in
            defer { self?.read = nil; self?.readAction = nil; self?.scheduleRefresh() }
            do {
                let result = try await windowStore.client.application(peer, operation: .conversationRead) {
                    try $0.findConversation(conversationId: id)
                }
                guard let result else { throw MobileError.missingConversation }
                if !Task.isCancelled { self?.openConversation?(ConversationTarget(result, peer: peer)) }
            } catch { if !Task.isCancelled { self?.retryFailure = mobileError(error) } }
        }
        refreshRows()
    }

    private func conversationRead(_ problem: AppProblem) -> Bool {
        let activity = problem.record.activity.id
        return activity.hasSuffix(":open-conversation") || activity.hasSuffix(":poll-conversation")
    }

    private func canRetry(_ problem: AppProblem) -> Bool {
        guard problem.isOpen else { return false }
        let activity = problem.record.activity.id
        switch problem.origin {
        case nil: return windowStore != nil && activity.hasSuffix(":device-connection")
        case .device(let peer):
            return problem.listRead && browsers?.browser(peer) != nil &&
                !recoveryButtons(for: problem).contains(.reloadList)
        case .conversation(let peer, _, _):
            return windowStore?.directory.isConnected(peer) == true &&
                conversationRead(problem)
        }
    }

    private func retry(_ problem: AppProblem) {
        guard read == nil, canRetry(problem), let windowStore else { return }
        retryFailure = nil
        readAction = "retry"
        read = Task { [weak self] in
            defer { self?.read = nil; self?.readAction = nil; self?.scheduleRefresh() }
            switch problem.origin {
            case nil:
                await windowStore.directory.refresh()
            case .device(let peer):
                await self?.browsers?.browser(peer)?.refresh()
            case .conversation(let peer, let id, _):
                let work = await ProblemStore.shared.begin()
                do {
                    let found = try await windowStore.client.application(peer, operation: .conversationRead) { try $0.findConversation(conversationId: id) }
                    guard let found else { throw MobileError.missingConversation }
                    _ = try await windowStore.client.fullTranscript(ConversationAddress(found.conversation, peer: peer))
                    self?.store.recover(problem, work: work)
                } catch {
                    self?.retryFailure = mobileError(error)
                    self?.store.retryFailed(problem, error: error, work: work)
                }
            }
        }
        refreshRows()
    }

    override func select(_ id: String) {
        if let problem {
            switch id {
            case "copy": UIPasteboard.general.string = problem.diagnostic
            case "clear": clear(problem)
            case "retry": retry(problem)
            case "origin":
                switch problem.origin {
                case .device(let peer): openDevice?(peer)
                case .conversation(let peer, let id, _) where canOpen(peer): openListedConversation(id, peer: peer)
                default: break
                }
            default:
                if let button = recoveryButtons(for: problem).first(where: { $0.rowID == id }), let peer = problem.origin?.peer {
                    recover(button, peer: peer)
                }
            }
        } else if let remoteSelection {
            switch id {
            case "discard":
                confirm(L10n.text("放弃恢复？"), message: L10n.text("Velune 将停止尝试恢复这一轮。已有会话、消息和草稿会保留。"),
                        action: L10n.text("放弃恢复")) { [weak self] in self?.recovery.discard(remoteSelection) }
            case "remoteOrigin":
                readAction = id
                openListedConversation(remoteSelection.entry.conversationId, peer: remoteSelection.peer)
            case "copyRemote":
                let entry = remoteSelection.entry
                UIPasteboard.general.string = [L10n.diagnostic(entry.detail),
                                               L10n.text("会话：{0}\n代理：{1}", entry.conversationId, entry.runtimeId)].joined(separator: "\n")
            default: break
            }
        } else if let remote = recoveryRows[id] {
            pushDetails(remote: remote)
        } else if store.items.contains(where: { $0.id == id }) {
            pushDetails(selected: id)
        }
    }

    private func pushDetails(selected: String? = nil, remote: RecoveryProblems.Selection? = nil) {
        let page = DeviceProblemsViewController(windowStore: windowStore, browsers: browsers, selected: selected, remote: remote, recovery: recovery, store: store)
        page.openConversation = openConversation
        page.openDevice = openDevice
        navigationController?.pushViewController(page, animated: true)
    }

    #if DEBUG
    func acceptanceProblemRow(source: String, peer: String?) -> String? {
        guard selected == nil, remoteSelection == nil, let peer else { return nil }
        return store.items.first {
            $0.source == source && $0.isOpen && $0.origin?.peer == peer
        }?.id
    }

    func acceptanceRecoveryRow(label: String, peer: String?) -> String? {
        guard let peer, problem?.origin?.peer == peer else { return nil }
        return acceptanceRows.first { row in
            (row["id"] as? String)?.hasPrefix("recovery:") == true && row["enabled"] as? Bool == true
                && row["title"] as? String == label
        }?["id"] as? String
    }
    #endif

    private func clear(_ problem: AppProblem) {
        confirm(L10n.text("清除此条问题？"), message: L10n.text("将删除此设备上的诊断记录。"), action: L10n.text("清除")) { [weak self] in
            self?.store.clear(problem)
            if self?.selected == problem.id { self?.navigationController?.popViewController(animated: true) }
        }
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard let problem = store.items.first(where: { $0.id == id }) else { return [] }
        return [UIAction(title: L10n.text("复制诊断")) { _ in UIPasteboard.general.string = problem.diagnostic },
                UIAction(title: L10n.text("清除"), attributes: .destructive) { [weak self] _ in self?.clear(problem) }]
    }

    override func swipe(_ id: String) -> UISwipeActionsConfiguration? {
        guard let problem = store.items.first(where: { $0.id == id }) else { return nil }
        let swipe = UISwipeActionsConfiguration(actions: [UIContextualAction(style: .destructive, title: L10n.text("清除")) { [weak self] _, _, done in
            self?.clear(problem)
            done(true)
        }])
        swipe.performsFirstActionWithFullSwipe = false
        return swipe
    }
}
