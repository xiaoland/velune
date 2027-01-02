import Combine
import AppKit
import Network
import VeluneBindings

final class RemoteEndpointBox: @unchecked Sendable {
    private let condition = NSCondition()
    private var endpoint: VeluneRemoteEndpoint?
    var value: VeluneRemoteEndpoint? {
        get { condition.withLock { endpoint } }
        set { condition.withLock { endpoint = newValue; condition.broadcast() } }
    }

    func opened(within seconds: TimeInterval) -> VeluneRemoteEndpoint? {
        let deadline = Date().addingTimeInterval(seconds)
        return condition.withLock {
            while endpoint == nil, condition.wait(until: deadline) {}
            return endpoint
        }
    }
}

@MainActor final class DeviceHub: ObservableObject {
    private(set) static var shared: DeviceHub?
    @Published private(set) var state: RemoteServiceSnapshot?
    @Published private(set) var failure: String?
    @Published private(set) var invitation: BindingRemoteInvitation?
    @Published private var invitationRequest: UUID?
    var creatingInvitation: Bool { invitationRequest != nil }
    private let local: Transport
    private let endpoint = RemoteEndpointBox()
    private let mcpDefaults: UserDefaults
    lazy var mcpSessionSharing = MCPSessionSharing(endpoint: endpoint, defaults: mcpDefaults)
    lazy var hapiSharing = HapiSharing(endpoint: endpoint, stateDirectory: local.stateDirectory)
    let networkSettings = RemoteNetworkSettingsModel()
    private(set) lazy var projectLibrarySync = ProjectLibrarySync(hub: self)
    private var stores: [String: DeviceStore] = [:]
    weak var localStore: DeviceStore?
    var openWorkspaceWindow: ((WindowSeed) -> Void)?
    private var prompted: Set<String> = []
    private let queue = DispatchQueue(label: "local.velune.remote", qos: .userInitiated)
    private let networkMonitor = NWPathMonitor()

    deinit { networkMonitor.cancel() }

    init(local: Transport, mcpDefaults: UserDefaults = .standard) {
        self.local = local
        self.mcpDefaults = mcpDefaults
        Self.shared = self
    }

    static var deviceName: String { Host.current().localizedName ?? "Mac" }

    func start() {
        let local = local, endpoint = endpoint, legacy = mcpSessionSharing.legacyConfiguration
        let monitor = networkMonitor, queue = queue
        queue.async { [weak self] in
            do {
                let directory = local.stateDirectory.appendingPathComponent("remote", isDirectory: true)
                try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
                let options = BindingRemoteOptions(
                    identityFile: directory.appendingPathComponent("device-identity").path,
                    stateFile: directory.appendingPathComponent("remote-state.json").path,
                    deviceName: Self.deviceNameOffMain(),
                    relay: RelayConfig(builtIn: true, urls: []), discovery: .developmentPublic, pathPolicy: .automatic,
                    bindAddresses: [], requestTimeoutMs: 30_000)
                let opened = try local.openRemoteEndpoint(options)
                let first = try MCPSessionSharing.migrateLegacy(legacy, from: opened.readState(), endpoint: opened)
                endpoint.value = opened
                try opened.startLocalControl(directory: directory.path)
                monitor.pathUpdateHandler = { _ in opened.networkInterfacesChanged() }
                monitor.start(queue: queue)
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.apply(first)
                    Task { await self.mcpSessionSharing.restoreGatewayAccess() }
                }
                Self.observe(opened.observeState()) { snapshot in DispatchQueue.main.async { self?.apply(snapshot) } }
            } catch {
                DispatchQueue.main.async { self?.failure = L10n.text("远程控制服务无法启动：{value}", ClientTelemetry.message(error)) }
            }
        }
    }

    nonisolated private static func deviceNameOffMain() -> String { Host.current().localizedName ?? "Mac" }

    nonisolated private static func observe(_ observer: VeluneRemoteStateObserver, _ deliver: @escaping @Sendable (RemoteServiceSnapshot) -> Void) {
        let thread = Thread {
            while true {
                do {
                    deliver(try observer.nextChange())
                } catch BindingError.Diagnostic(_, _, _, _, _, .closed, _) {
                    return
                } catch {
                    Thread.sleep(forTimeInterval: 1)
                }
            }
        }
        thread.name = "velune-remote-state"
        thread.start()
    }

    private func apply(_ snapshot: RemoteServiceSnapshot) {
        guard state?.version != snapshot.version else { return }
        let previous = state
        state = snapshot
        networkSettings.receive(snapshot.network)
        mcpSessionSharing.apply(snapshot.mcpGateway)
        let knownPeers = Set(snapshot.contacts.map(\.peerId))
        stores = stores.filter { knownPeers.contains($0.key) }
        prepareStores(snapshot, previous: previous)
        if let invitation, Date().timeIntervalSince1970 > Double(invitation.expiresAtUnixSeconds) || snapshot.incomingPairings.contains(where: { $0.phase == .awaitingApproval }) {
            self.invitation = nil
        }
        for pairing in snapshot.incomingPairings where pairing.phase == .awaitingApproval && !prompted.contains(pairing.attemptId) {
            prompted.insert(pairing.attemptId)
            promptApproval(pairing)
        }
    }

    private func prepareStores(_ snapshot: RemoteServiceSnapshot, previous: RemoteServiceSnapshot?) {
        for contact in snapshot.contacts where contact.hostsSessions && !contact.paused {
            guard case .confirmed = contact.confirmation else { continue }
            let store = store(for: contact.peerId)
            store.start()
            if let status = snapshot.controllers.first(where: { $0.peerId == contact.peerId }), status.phase == .connected {
                store.connected(epoch: status.connectionEpoch)
                let prior = previous?.controllers.first { $0.peerId == contact.peerId }
                if prior?.phase != .connected || prior?.connectionEpoch != status.connectionEpoch {
                    projectLibrarySync.sync(peerID: contact.peerId)
                }
            }
        }
    }

    func retryConnection(_ peerID: String) {
        guard let store = stores[peerID] else { return }
        store.retryConfiguration(feedback: store.connectionRetryFeedback, reconnect: true)
    }

    func peerID(of store: DeviceStore) -> String? {
        stores.first { $0.value === store }?.key
    }

    func openDevice(_ peerID: String) {
        if let window = ConversationWindowModel.openWorkspaceWindow() {
            window.showDevice(peerID)
            window.window?.deminiaturize(nil)
            window.window?.makeKeyAndOrderFront(nil)
            return
        }
        openWorkspaceWindow?(.deviceList(peerID))
    }

    func statusText(for peerID: String) -> String {
        if let outgoing = state?.outgoingPairings.first(where: { $0.peerId == peerID }), outgoing.phase != .granted {
            switch outgoing.phase {
            case .awaitingReady, .awaitingApproval:
                let code = Self.grouped(outgoing.verificationCode ?? "")
                return L10n.text("等待对方允许，核对码 {value}", code)
            case .rejected: return L10n.text("对方已拒绝")
            case .expired: return L10n.text("邀请已过期")
            case .disconnected: return L10n.text("配对时连接中断")
            case .granted: break
            }
        }
        if state?.contacts.first(where: { $0.peerId == peerID })?.paused == true { return L10n.text("已停用") }
        guard let controller = controller(peerID) else { return L10n.text("未连接") }
        switch controller.phase {
        case .connected:
            guard let first = controller.viaDeviceIds.first else { return L10n.text("已连接") }
            let name = self.name(of: first)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let device = name.isEmpty ? L10n.text("设备") : name
            let via = controller.viaDeviceIds.count == 1 ? device : L10n.text("{0}等{1}台设备", device, controller.viaDeviceIds.count)
            return L10n.text("已连接，经{value}中转", via)
        case .connecting, .discovering: return L10n.text("正在连接")
        case .recovering: return L10n.text("正在重新连接")
        case .suspended, .disconnected: return L10n.text("未连接")
        case .blocked: return controller.errorDetail.map(L10n.diagnostic) ?? L10n.text("无法连接")
        }
    }

    private func promptApproval(_ pairing: PairingStatus) {
        NSApp.requestUserAttention(.criticalRequest)
        let alert = NSAlert()
        alert.messageText = L10n.text("“{value}”请求加入可信设备网", pairing.name)
        let scope = L10n.text("加入后，可信设备可远程操作对方开放的会话、代理和配置，也可相互读取和修改遥测开关、接收地址、采样率和认证信息。\n\n运行中的可信设备可中转连接。")
        alert.informativeText = L10n.text("请确认对方设备上显示的核对码与下面一致：\n\n{0}\n\n{1}", Self.grouped(pairing.verificationCode ?? ""), scope)
        alert.addButton(withTitle: L10n.text("允许"))
        alert.addButton(withTitle: L10n.text("拒绝"))
        alert.buttons[0].keyEquivalent = ""
        alert.buttons[1].keyEquivalent = ""
        alert.window.defaultButtonCell = nil
        let timer = Timer(timeInterval: 0.25, repeats: true) { [endpoint] _ in
            guard let snapshot = try? endpoint.value?.readState() else { return }
            if !snapshot.incomingPairings.contains(where: { $0.attemptId == pairing.attemptId && $0.phase == .awaitingApproval }) {
                MainActor.assumeIsolated { NSApp.abortModal() }
            }
        }
        RunLoop.main.add(timer, forMode: .modalPanel)
        defer { timer.invalidate(); alert.window.orderOut(nil) }
        let response = alert.runModal()
        if response == .alertFirstButtonReturn {
            perform(L10n.text("允许")) { _ = try $0.approvePairing(attemptId: pairing.attemptId, expectedPeerId: pairing.peerId) }
        } else if response == .alertSecondButtonReturn {
            perform(L10n.text("拒绝")) { _ = try $0.rejectPairing(attemptId: pairing.attemptId, expectedPeerId: pairing.peerId) }
        }
    }

    static func grouped(_ code: String) -> String {
        code.count == 8 ? "\(code.prefix(4)) \(code.suffix(4))" : code
    }
    nonisolated func remoteEndpoint() throws -> VeluneRemoteEndpoint {
        guard let value = endpoint.value else { throw TransportError.unavailable }; return value
    }

    func deferAction(peer: String, title: String, command: VeluneBindings.Command,
                     completed: @escaping @MainActor @Sendable (Bool) -> Void) {
        perform(L10n.text("加入待执行操作"), completed: completed) {
            _ = try $0.enqueueOperation(peerId: peer, title: title, command: command)
        }
    }

    func removeAction(_ id: String) {
        perform(L10n.text("移除记录")) { try $0.removeOutboxItem(id: id) }
    }

    private func perform(_ action: String, completed: (@MainActor @Sendable (Bool) -> Void)? = nil,
                         _ body: @escaping @Sendable (VeluneRemoteEndpoint) throws -> Void) {
        let endpoint = endpoint, local = local
        queue.async { [weak self] in
            ProblemWork.run(transport: local) {
                do {
                    guard let opened = endpoint.value else { throw TransportError.unavailable }
                    try body(opened)
                    let snapshot = try opened.readState()
                    ProblemWork.complete {
                        self?.failure = nil
                        self?.apply(snapshot)
                        completed?(true)
                    }
                } catch {
                    ProblemWork.complete {
                        self?.failure = L10n.text("{0}失败：{1}", action, ClientTelemetry.message(error))
                        completed?(false)
                    }
                }
            }
        }
    }

    func setIngress(_ enabled: Bool) { perform(enabled ? L10n.text("开启远程控制") : L10n.text("关闭远程控制")) { try $0.setControlIngress(enabled: enabled) } }

    func createInvitation() {
        guard !creatingInvitation else { return }
        let request = UUID()
        invitationRequest = request
        let endpoint = endpoint
        queue.async { [weak self] in
            let result = Result {
                guard let opened = endpoint.value else { throw TransportError.unavailable }
                if !(try opened.readState().controlIngress) { try opened.setControlIngress(enabled: true) }
                let invitation = try opened.createInvitation(lifetimeSeconds: 300)
                return (invitation, try opened.readState())
            }
            DispatchQueue.main.async {
                guard let self, self.invitationRequest == request else { return }
                self.invitationRequest = nil
                switch result {
                case .success(let (invitation, snapshot)):
                    self.failure = nil
                    self.invitation = invitation
                    self.apply(snapshot)
                case .failure(let error):
                    self.failure = L10n.text("生成邀请失败：{value}", ClientTelemetry.message(error))
                }
            }
        }
    }

    func cancelInvitation() {
        invitationRequest = nil
        invitation = nil
    }

    func beginPairing(_ encoded: String, completed: @escaping @MainActor @Sendable (Bool) -> Void) {
        let text = encoded.trimmingCharacters(in: .whitespacesAndNewlines)
        perform(L10n.text("连接设备"), completed: completed) { _ = try $0.beginPairing(encoded: text) }
    }

    func cancelPairing(_ peerID: String) { perform(L10n.text("取消配对")) { _ = try $0.cancelPairing(peerId: peerID) } }
    func setEnabled(_ enabled: Bool, for peerID: String) {
        perform(enabled ? L10n.text("启用设备") : L10n.text("停用设备")) { try $0.setDeviceEnabled(peerId: peerID, enabled: enabled) }
    }
    func revoke(_ peerID: String) { perform(L10n.text("在本机撤销信任")) { try $0.revokeControl(peerId: peerID) } }
    func forget(_ peerID: String) {
        perform(L10n.text("移除设备")) { try $0.forgetDevice(peerId: peerID) }
    }

    func store(for peerID: String) -> DeviceStore {
        if let store = stores[peerID] { return store }
        let endpoint = endpoint
        let view = "mac-\(UUID().uuidString)"
        let transport = Transport(stateDirectory: local.stateDirectory, telemetry: local.telemetryResult) {
            guard let opened = endpoint.opened(within: 30) else { throw TransportError.unavailable }
            let deadline = Date().addingTimeInterval(30)
            while Date() < deadline, case .pending = try opened.readState().contacts.first(where: { $0.peerId == peerID })?.confirmation {
                Thread.sleep(forTimeInterval: 0.5)
            }
            let application = try opened.connect(peerId: peerID, viewId: view)
            try? opened.setControllerActivity(peerId: peerID, selected: true, foreground: true)
            return application
        }
        let store = DeviceStore(transport: transport, peerID: peerID)
        stores[peerID] = store
        return store
    }

    func name(of peerID: String) -> String? { state?.contacts.first { $0.peerId == peerID }?.name }

    func controller(_ peerID: String) -> ControllerStatus? { state?.controllers.first { $0.peerId == peerID } }
}

#if VELUNE_DEV_CHECKS
extension DeviceHub {
    func installForCheck(_ snapshot: RemoteServiceSnapshot, stores: [String: DeviceStore] = [:],
                         invitation: BindingRemoteInvitation? = nil, remoteEndpoint: VeluneRemoteEndpoint? = nil) {
        if let remoteEndpoint { endpoint.value = remoteEndpoint }
        self.invitation = invitation
        self.stores = stores
        state = snapshot
        networkSettings.receive(snapshot.network)
        mcpSessionSharing.apply(snapshot.mcpGateway)
    }
}
#endif
