import UIKit
import Combine

var trustExplanation: String {
    L10n.text("配对后，信任组内的设备完全互通：任意一台都可以查看和操作其他设备，也可以为彼此中转连接。")
}

final class DevicesViewController: DeviceSettingsListController {
    let windowStore: WindowStore
    private let network: RemoteNetworkSettingsModel
    private let endpoint: RemoteNetworkSettingsViewController.Endpoint
    private let live: Bool
    private var retrying = false
    private let close: (() -> Void)?
    private var contacts: [DeviceContact] { windowStore.directory.state?.contacts ?? [] }
    private var incoming: [PairingStatus] { windowStore.directory.state?.incomingPairings.filter { $0.phase == .awaitingApproval } ?? [] }
    private var invitation: BindingRemoteInvitation?
    private var invitationExpiry: Task<Void, Never>?
    private var pairingBusy: String?
    private var pairingFailure: String?
    private var deviceBusy = Set<String>()
    private var deviceFailures: [String: String] = [:]
    private weak var browsers: DeviceLists?

    init(windowStore: WindowStore, network: RemoteNetworkSettingsModel? = nil,
         live: Bool = true, close: (() -> Void)? = nil, browsers: DeviceLists? = nil,
         endpoint: @escaping RemoteNetworkSettingsViewController.Endpoint = { try RemoteService.shared.resources.endpoint() }) {
        self.windowStore = windowStore
        self.browsers = browsers
        self.network = network ?? RemoteNetworkSettingsModel()
        self.live = live
        self.close = close
        self.endpoint = endpoint
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("设备")
        if live {
            windowStore.directory.$state
                .compactMap { $0?.network }
                .filter { $0.saved != nil }
                .removeDuplicates()
                .sink { [weak model = self.network] in model?.receive($0) }
                .store(in: &subscriptions)
        }
    }
    required init?(coder: NSCoder) { fatalError() }
    override func viewDidLoad() {
        super.viewDidLoad()
        configureBars()
        windowStore.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        network.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        ProblemStore.shared.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        let refresh = UIRefreshControl()
        refresh.addAction(UIAction { [weak self] _ in self?.retry() }, for: .valueChanged)
        if live { list.refreshControl = refresh }
        browsers?.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }
    deinit { invitationExpiry?.cancel() }

    private var addItem: UIBarButtonItem!
    private func configureBars() {
        addItem = UIBarButtonItem(systemItem: .add, primaryAction: UIAction { [weak self] _ in self?.select("add") })
        addItem.accessibilityLabel = L10n.text("添加设备")
        addItem.isHidden = windowStore.directory.trustedMembers.isEmpty
        addItem.isEnabled = live
        navigationItem.rightBarButtonItems = [addItem]
        if let close { addSettingsDoneButton(close) }
    }
    override func refreshRows() {
        if addItem.isHidden != windowStore.directory.trustedMembers.isEmpty { addItem.isHidden = windowStore.directory.trustedMembers.isEmpty }
        if windowStore.directory.state?.controlIngress != true || !incoming.isEmpty { clearInvitation() }
        super.refreshRows()
    }
    override func sections() -> [(String, [Row])] {
        var rows = windowStore.directory.trustedMembers.map { member in
            let peer = member.peerId
            let hostsSessions = contacts.contains { $0.peerId == peer && $0.hostsSessions }
            let localContact = contacts.contains { $0.peerId == peer }
            var row = Row(id: peer, title: windowStore.directory.trustedName(peer),
                          detail: [hostsSessions ? windowStore.directory.status(peer) : nil, deviceFailures[peer]].compactMap { $0 }.joined(separator: "\n"),
                          symbol: "desktopcomputer", disclosure: localContact, menu: !deviceBusy.contains(peer))
            row.busy = deviceBusy.contains(peer)
            row.enabled = !deviceBusy.contains(peer)
            return row
        }
        if windowStore.directory.state == nil {
            if !retrying, let problem = ProblemStore.shared.items.first(where: { $0.source == "设备连接" && $0.isOpen }) {
                rows = [Row(id: "error", title: L10n.text("无法连接设备服务"), detail: problem.detail),
                        Row(id: "retry", title: L10n.text("重试"), enabled: live, action: true)]
            } else {
                rows = [Row(id: "connecting", title: L10n.text("正在连接设备服务…"))]
            }
        } else if rows.isEmpty {
            rows.append(Row(id: "add", title: L10n.text("添加设备"),
                            symbol: "plus", enabled: live, action: true))
        }
        let enabled = network.network?.relayCandidates.filter(\.enabled) ?? []
        let summary: String?
        if network.network?.phase == .failed || network.network == nil && network.failure != nil { summary = L10n.text("设置需要处理") }
        else if network.network == nil { summary = nil }
        else if enabled.isEmpty { summary = L10n.text("优先直连，目前未启用中继") }
        else if enabled.contains(where: { $0.reachability == .reachable }) { summary = L10n.text("中继可达") }
        else { summary = L10n.text("{value} 台中继已启用", enabled.count) }
        let agents = (browsers?.browsers ?? []).filter { browser in
            browser.runtimes.contains { browser.problem($0.id) != nil }
        }.map { browser in
            Row(id: "agents:" + browser.peer, title: windowStore.directory.deviceName(browser.peer), disclosure: true)
        }
        var sections = [(L10n.text("本机"), pairingRows()), (L10n.text("信任组"), rows)]
        if !agents.isEmpty { sections.append((L10n.text("代理"), agents)) }
        sections.append((L10n.text("连接"), [
            Row(id: "network", title: L10n.text("自动连接"), detail: summary, symbol: "network", disclosure: true),
            Row(id: "outbox", title: L10n.text("待执行操作"), detail: windowStore.directory.state.map { String($0.outbox.count) },
                symbol: "tray.full", enabled: live, disclosure: true),
            Row(id: "ports", title: L10n.text("端口转发"),
                detail: windowStore.directory.state.map { $0.portForwards.isEmpty ? L10n.text("在两台设备间访问本地服务") : L10n.text("正在转发 {value} 个端口", $0.portForwards.count) },
                symbol: "arrow.left.arrow.right", enabled: live, disclosure: true),
        ]))
        return sections
    }

    private func pairingRows() -> [Row] {
        guard let state = windowStore.directory.state else { return [] }
        var ingress = Row(id: "ingress", title: L10n.text("允许其他设备控制本机"),
                          enabled: live && pairingBusy == nil, toggle: state.controlIngress)
        ingress.busy = pairingBusy == "ingress"
        var rows = [ingress]
        rows.append(Row(id: "trust", title: state.controlIngress ? trustExplanation
                        : L10n.text("关闭后，其他设备无法控制本机，也无法与本机配对。")))
        if state.controlIngress {
            if incoming.isEmpty {
                if invitation != nil {
                    rows += [Row(id: "copyInvitation", title: L10n.text("复制邀请"), action: true),
                             Row(id: "shareInvitation", title: L10n.text("分享邀请"), action: true),
                             Row(id: "endInvitation", title: L10n.text("完成"), action: true)]
                } else {
                    var invite = Row(id: "invite", title: L10n.text("生成邀请"), enabled: live && pairingBusy == nil, action: true)
                    invite.busy = pairingBusy == "invite"
                    rows.append(invite)
                }
            }
            rows += incoming.map { pairing in
                let code = pairing.verificationCode.map { "\($0.prefix(4)) \($0.suffix(4))" }
                var row = Row(id: "pairing:" + pairing.attemptId, title: L10n.text("「{value}」请求配对", pairing.name),
                              detail: code, enabled: live && pairingBusy == nil, menu: true)
                row.busy = pairingBusy == row.id
                return row
            }
        }
        if let pairingFailure { rows.append(Row(id: "pairingFailure", title: pairingFailure)) }
        return rows
    }

    private func clearInvitation() {
        invitation = nil
        invitationExpiry?.cancel()
        invitationExpiry = nil
    }

    private func runPairing(_ operation: String, _ action: @escaping (VeluneRemoteEndpoint) throws -> BindingRemoteInvitation?) {
        guard live, pairingBusy == nil else { return }
        pairingBusy = operation
        pairingFailure = nil
        refreshRows()
        Task {
            defer { pairingBusy = nil; refreshRows() }
            do {
                let created = try await windowStore.client.service(action)
                await windowStore.directory.refresh()
                guard let created, incoming.isEmpty, windowStore.directory.state?.controlIngress == true else { return }
                invitation = created
                invitationExpiry?.cancel()
                invitationExpiry = Task { [weak self] in
                    let remaining = Double(created.expiresAtUnixSeconds) - Date().timeIntervalSince1970
                    do { try await Task.sleep(for: .seconds(max(0, remaining))) } catch { return }
                    self?.clearInvitation()
                    self?.refreshRows()
                }
            } catch { pairingFailure = mobileError(error) }
        }
    }

    override func toggle(_ id: String, _ on: Bool) {
        guard id == "ingress" else { return }
        runPairing("ingress") { try $0.setControlIngress(enabled: on); return nil }
    }

    private func retry() {
        guard !retrying else { return }
        retrying = true
        refreshRows()
        Task {
            await windowStore.directory.refresh()
            retrying = false
            list.refreshControl?.endRefreshing()
            refreshRows()
        }
    }
    override func select(_ id: String) {
        switch id {
        case "retry": retry()
        case "invite": runPairing("invite") { try $0.createInvitation(lifetimeSeconds: 300) }
        case "endInvitation": clearInvitation(); refreshRows()
        case "copyInvitation": UIPasteboard.general.string = invitation?.encoded
        case "shareInvitation":
            guard let invitation else { return }
            let share = UIActivityViewController(activityItems: [invitation.encoded], applicationActivities: nil)
            if let path = source.indexPath(for: id) { share.popoverPresentationController?.sourceView = list.cellForItem(at: path) }
            present(share, animated: true)
        case "add":
            present(UINavigationController(rootViewController: AddDeviceViewController(windowStore: windowStore)), animated: true)
        case "outbox":
            navigationController?.pushViewController(OutboxViewController(directory: windowStore.directory), animated: true)
        case "ports":
            navigationController?.pushViewController(PortForwardViewController(store: windowStore), animated: true)
        case "network":
            let page = connectionPage()
            navigationController?.pushViewController(page, animated: true)
        default:
            if let browser = browsers?.browsers.first(where: { "agents:" + $0.peer == id }) {
                let page = DeviceExecutableViewController(browser: browser, name: windowStore.directory.deviceName(browser.peer))
                if let close { page.addSettingsDoneButton(close) }
                navigationController?.pushViewController(page, animated: true)
                return
            }
            guard contacts.contains(where: { $0.peerId == id }) else { return }
            let detail = DeviceDetailsController(windowStore: windowStore, peer: id, live: live, close: close)
            navigationController?.pushViewController(detail, animated: true)
        }
    }
    func connectionPage() -> UIViewController {
        let page = RemoteNetworkSettingsViewController(model: network, endpoint: endpoint)
        if let close { page.addSettingsDoneButton(close) }
        return page
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        if let pairing = incoming.first(where: { "pairing:" + $0.attemptId == id }) {
            return [UIAction(title: L10n.text("核对一致，允许"),
                             attributes: pairing.verificationCode?.isEmpty == false ? [] : .disabled) { [weak self] _ in
                self?.runPairing("pairing:" + pairing.attemptId) { _ = try $0.approvePairing(attemptId: pairing.attemptId, expectedPeerId: pairing.peerId); return nil }
            }, UIAction(title: L10n.text("拒绝"), attributes: .destructive) { [weak self] _ in
                self?.runPairing("pairing:" + pairing.attemptId) { _ = try $0.rejectPairing(attemptId: pairing.attemptId, expectedPeerId: pairing.peerId); return nil }
            }]
        }
        guard windowStore.directory.trustedMembers.contains(where: { $0.peerId == id }) else { return [] }
        let hasContact = contacts.contains { $0.peerId == id }
        var menu = [UIAction(title: L10n.text("复制设备 ID"), image: UIImage(systemName: "doc.on.doc")) { _ in UIPasteboard.general.string = id }]
        if hasContact {
            menu.insert(UIAction(title: L10n.text("查看设备详情"), image: UIImage(systemName: "info.circle")) { [weak self] _ in self?.select(id) }, at: 0)
        }
        if live {
            menu.append(UIAction(title: L10n.text("在本机撤销信任…"), image: UIImage(systemName: "person.crop.circle.badge.minus"), attributes: .destructive) { [weak self] _ in self?.revoke(id) })
            if hasContact {
                menu.append(UIAction(title: L10n.text("移除"), image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in self?.forget(id) })
            }
        }
        return menu
    }
    override func swipe(_ id: String) -> UISwipeActionsConfiguration? {
        guard live, windowStore.directory.trustedMembers.contains(where: { $0.peerId == id }) else { return nil }
        let hasContact = contacts.contains { $0.peerId == id }
        let title = hasContact ? L10n.text("移除") : L10n.text("撤销信任")
        let swipe = UISwipeActionsConfiguration(actions: [UIContextualAction(style: .destructive, title: title) { [weak self] _, _, done in
            if hasContact { self?.forget(id) } else { self?.revoke(id) }
            done(true)
        }])
        swipe.performsFirstActionWithFullSwipe = false
        return swipe
    }
    private func revoke(_ peer: String) { confirmRevoke(peer, in: windowStore) }
    private func forget(_ peer: String) { confirmForget(peer, in: windowStore) }

    fileprivate func deviceActionBegan(_ peer: String, operation: String) {
        deviceBusy.insert(peer)
        deviceFailures[peer] = nil
        refreshRows()
    }

    fileprivate func deviceActionEnded(_ peer: String, operation: String, failure: String?) {
        deviceBusy.remove(peer)
        deviceFailures[peer] = failure
        refreshRows()
    }
}

fileprivate protocol DeviceActionFeedbackController: AnyObject {
    func deviceActionBegan(_ peer: String, operation: String)
    func deviceActionEnded(_ peer: String, operation: String, failure: String?)
}

extension DevicesViewController: DeviceActionFeedbackController {}
extension DeviceDetailsController: DeviceActionFeedbackController {}

extension DeviceSettingsListController {
    func confirmRevoke(_ peer: String, in windowStore: WindowStore, done: (() -> Void)? = nil) {
        confirm(L10n.text("在本机撤销对「{value}」的信任？", windowStore.directory.trustedName(peer)),
                message: L10n.text("这台设备将无法再控制本机。其他设备之间的信任关系不变。"), action: L10n.text("撤销信任")) { [weak self] in
            self?.runDeviceAction(peer, operation: "revoke", in: windowStore, { try await $0.revoke(peer) }, done: done)
        }
    }

    func confirmForget(_ peer: String, in windowStore: WindowStore, done: (() -> Void)? = nil) {
        let unconfirmed = windowStore.directory.state?.pending.count { $0.peerId == peer && $0.status != .completed && $0.status != .businessFailed } ?? 0
        var message = L10n.text("本机不会再通过普通发现重新加入它。其他设备上的关系不变。")
        if unconfirmed > 0 { message += "\n" + L10n.text("还有 {value} 项操作结果待确认，移除后不再确认。", unconfirmed) }
        confirm(L10n.text("在本机移除“{value}”？", windowStore.directory.trustedName(peer)), message: message, action: L10n.text("移除设备")) { [weak self] in
            self?.runDeviceAction(peer, operation: "forget", in: windowStore, { try await $0.forget(peer) }, done: done)
        }
    }

    /// Runs a confirmed device action and shows a refusal here, so it never looks like nothing happened.
    private func runDeviceAction(_ peer: String, operation: String, in windowStore: WindowStore,
                                 _ action: @escaping (RemoteClient) async throws -> Void, done: (() -> Void)?) {
        let name = windowStore.directory.deviceName(peer)
        let feedback = self as? DeviceActionFeedbackController
        feedback?.deviceActionBegan(peer, operation: operation)
        Task {
            let work = await ProblemStore.shared.begin()
            do {
                try await action(windowStore.client)
                ProblemStore.shared.recover(key: "device-action:" + operation, origin: .device(peer), work: work)
                await windowStore.directory.refresh()
                feedback?.deviceActionEnded(peer, operation: operation, failure: nil)
                done?()
            } catch {
                let message = mobileError(error)
                feedback?.deviceActionEnded(peer, operation: operation, failure: message)
                ProblemStore.shared.record(error, source: "设备操作", context: name, origin: .device(peer), work: work, key: "device-action:" + operation)
                if feedback == nil {
                    let alert = UIAlertController(title: name, message: message, preferredStyle: .alert)
                    alert.addAction(UIAlertAction(title: L10n.text("完成"), style: .cancel))
                    present(alert, animated: true)
                }
            }
        }
    }
}

final class DeviceDetailsController: DeviceSettingsListController {
    private let windowStore: WindowStore
    private let peer: String
    private let live: Bool
    private let close: (() -> Void)?
    private var epoch: UInt64?
    private var path: String?
    private var connectionRead: Task<Void, Never>?
    private var updating = false
    private var updateFailure: String?
    private var removalBusy: String?
    private var removalFailures: [String: String] = [:]

    init(windowStore: WindowStore, peer: String, live: Bool, close: (() -> Void)?) {
        self.windowStore = windowStore
        self.peer = peer
        self.live = live
        self.close = close
        super.init(nibName: nil, bundle: nil)
        title = windowStore.directory.deviceName(peer)
        if let close { addSettingsDoneButton(close) }
    }

    required init?(coder: NSCoder) { fatalError() }
    deinit { connectionRead?.cancel() }

    override func viewDidLoad() {
        super.viewDidLoad()
        windowStore.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }

    override func refreshRows() {
        let next = windowStore.directory.state?.controllers.first { $0.peerId == peer && $0.phase == .connected }?.connectionEpoch
        if live, next != epoch {
            epoch = next
            path = nil
            connectionRead?.cancel()
            if next != nil {
                connectionRead = Task { [weak self, client = windowStore.client, peer] in
                    let status = try? await client.application(peer, operation: .configurationRead) { try $0.connectionStatus() }
                    guard !Task.isCancelled, let self, let selected = status?.paths.first(where: \.selected) else { return }
                    let name = selected.kind == .direct ? L10n.text("直连") : selected.kind == .relay ? L10n.text("中继") : L10n.text("其它路径")
                    self.path = L10n.text("{0}，{1} ms", name, selected.rttMicroseconds / 1000)
                    self.scheduleRefresh()
                }
            }
        }
        super.refreshRows()
    }

    override func sections() -> [(String, [Row])] {
        guard let contact = windowStore.directory.state?.contacts.first(where: { $0.peerId == peer }) else {
            return [("", [Row(id: "empty", title: L10n.text("设备已移除"))])]
        }
        let requests = windowStore.directory.state?.pending.filter { $0.peerId == peer } ?? []
        let completed = requests.count { $0.status == .completed }
        let failed = requests.count { $0.status == .businessFailed }
        let pending = requests.count - completed - failed
        let error = windowStore.directory.state?.controllers.first { $0.peerId == peer }?.errorCode
        let detail = [path, error, pending > 0 ? L10n.text("{value} 项待确认", pending) : nil,
                      failed > 0 ? L10n.text("恢复确认 {value} 项失败", failed) : nil,
                      completed > 0 ? L10n.text("恢复确认 {value} 项已完成", completed) : nil].compactMap { $0 }.joined(separator: "\n")
        var enabled = Row(id: "enabled", title: L10n.text("启用此设备"),
                          detail: updateFailure, enabled: !updating, toggle: !contact.paused)
        enabled.busy = updating
        var rows = [
            Row(id: "status", title: windowStore.directory.status(peer), detail: detail.isEmpty ? nil : detail),
            Row(id: "copy", title: L10n.text("复制设备 ID"), detail: peer, action: true),
            enabled,
        ]
        if live, case .confirmed = contact.confirmation {
            if windowStore.directory.telemetryTargets.contains(where: { $0.peerId == peer }) {
                rows.append(Row(id: "telemetry", title: L10n.text("设备遥测"), disclosure: true))
                rows.append(Row(id: "ports", title: L10n.text("端口转发"), disclosure: true))
            }
        }
        if close != nil, windowStore.directory.peers.contains(where: { $0.peerId == peer }) {
            rows.append(Row(id: "filter", title: L10n.text("查看这台设备的会话"), action: true))
        }
        var removal: [Row] = []
        if live {
            if windowStore.directory.trustedMembers.contains(where: { $0.peerId == peer }) {
                var row = Row(id: "revoke", title: L10n.text("在本机撤销信任…"), detail: removalFailures["revoke"],
                              enabled: removalBusy == nil, action: true, destructive: true)
                row.busy = removalBusy == row.id
                removal.append(row)
            }
            var row = Row(id: "forget", title: L10n.text("在本机移除此设备…"), detail: removalFailures["forget"],
                          enabled: removalBusy == nil, action: true, destructive: true)
            row.busy = removalBusy == row.id
            removal.append(row)
        }
        return [(L10n.text("设备详情"), rows), ("", removal)]
    }

    override func select(_ id: String) {
        if id == "copy" { UIPasteboard.general.string = peer }
        if id == "ports" {
            navigationController?.pushViewController(PortForwardViewController(store: windowStore, peer: peer), animated: true)
        }
        if id == "telemetry" {
            navigationController?.pushViewController(DeviceTelemetryViewController(directory: windowStore.directory, mode: .target, peer: peer), animated: true)
        }
        if id == "revoke" { confirmRevoke(peer, in: windowStore) }
        if id == "forget" {
            confirmForget(peer, in: windowStore) { [weak self] in self?.navigationController?.popViewController(animated: true) }
        }
        if id == "filter", windowStore.directory.peers.contains(where: { $0.peerId == peer }), let close {
            windowStore.filter = peer
            close()
        }
    }

    fileprivate func deviceActionBegan(_ peer: String, operation: String) {
        removalBusy = operation
        removalFailures[operation] = nil
        refreshRows()
    }

    fileprivate func deviceActionEnded(_ peer: String, operation: String, failure: String?) {
        removalBusy = nil
        removalFailures[operation] = failure
        refreshRows()
    }

    override func toggle(_ id: String, _ on: Bool) {
        if !live {
            if let index = windowStore.directory.state?.contacts.firstIndex(where: { $0.peerId == peer }) { windowStore.directory.state?.contacts[index].paused = !on }
            return
        }
        updating = true
        updateFailure = nil
        refreshRows()
        Task {
            defer { updating = false; refreshRows() }
            let work = await ProblemStore.shared.begin()
            do {
                try await windowStore.client.service { try $0.setDeviceEnabled(peerId: peer, enabled: on) }
                ProblemStore.shared.recover(key: "device-enabled", origin: .device(peer), work: work)
                await windowStore.directory.refresh()
            } catch {
                updateFailure = mobileError(error)
                ProblemStore.shared.record(error, source: "设备设置", context: windowStore.directory.deviceName(peer), origin: .device(peer), work: work, key: "device-enabled")
            }
        }
    }
}
