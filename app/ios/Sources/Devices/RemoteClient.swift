import Foundation
import Network

final class ClientResources: @unchecked Sendable {
    private let lock = NSLock()
    private var owner: ClientTelemetry?
    private var service: VeluneRemoteEndpoint?
    func install(_ service: VeluneRemoteEndpoint) { lock.withLock { self.service = service } }
    func prepareTelemetry() throws -> ClientTelemetry {
        try lock.withLock {
            if let owner { return owner }
            var home = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                                    appropriateFor: nil, create: true).appendingPathComponent("client")
            try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try home.setResourceValues(values)
            let opened = try ClientTelemetry(home: home, platform: "ios", localLogs: true,
                developmentProfile: ProcessInfo.processInfo.environment["VELUNE_TELEMETRY_PROFILE"],
                runID: ProcessInfo.processInfo.environment["VELUNE_RUN_ID"])
            owner = opened
            return opened
        }
    }
    func telemetry() throws -> ClientTelemetry { try lock.withLock { guard let owner else { throw MobileError.unavailable }; return owner } }
    func endpoint() throws -> VeluneRemoteEndpoint { try lock.withLock { guard let service else { throw MobileError.unavailable }; return service } }
}

actor RemoteService {
    static let shared = RemoteService()
    nonisolated let resources = ClientResources()
    private struct ViewKey: Hashable { let peer: String; let view: String }
    private var endpoint: VeluneRemoteEndpoint?
    private var applications: [ViewKey: VeluneApplication] = [:]
    private var connecting: [ViewKey: Task<VeluneApplication, Error>] = [:]
    /// Each window's devices: a window lists and shows every paired device.
    private var windows: [String: (peers: Set<String>, foreground: Bool)] = [:]
    private let monitor = NWPathMonitor()
    private var networkSequence: UInt64 = 0

    func start(name: String) throws {
        guard endpoint == nil else { return }
        var directory = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true).appendingPathComponent("remote")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        let owner = try resources.prepareTelemetry()
        try owner.start()
        // Fresh acceptance simulators communicate with the isolated runner host directly.
        #if DEBUG
        let localAcceptance = ProcessInfo.processInfo.arguments.contains("--acceptance") &&
            ProcessInfo.processInfo.arguments.contains("--acceptance-local-network")
        #else
        let localAcceptance = false
        #endif
        let opened = try VeluneRemoteEndpoint.openWithTelemetry(options: BindingRemoteOptions(
            identityFile: directory.appendingPathComponent("device-identity").path,
            stateFile: directory.appendingPathComponent("remote-state.json").path,
            deviceName: name, relay: RelayConfig(builtIn: !localAcceptance, urls: []), discovery: localAcceptance ? .none : .developmentPublic,
            pathPolicy: .automatic, bindAddresses: [], requestTimeoutMs: 30_000), application: nil, telemetry: owner.binding)
        endpoint = opened; resources.install(opened)
        for peer in windows.values.reduce(into: Set<String>(), { $0.formUnion($1.peers) }) { try updateActivity(peer) }
        monitor.pathUpdateHandler = { [weak self] path in
            Task {
                let work = await ProblemStore.shared.begin()
                do {
                    try await self?.reportNetwork(path)
                    await ProblemStore.shared.recover(key: "network-change", work: work)
                }
                catch { await ProblemStore.shared.record(error, source: "网络变化", work: work, key: "network-change") }
            }
        }
        monitor.start(queue: DispatchQueue(label: "app.velune.ios.network"))
    }

    func service<T>(_ body: (VeluneRemoteEndpoint) throws -> T) throws -> T {
        guard let endpoint else { throw MobileError.unavailable }
        return try body(endpoint)
    }

    /// A view's handle on a device. Connecting waits for the device (up to the
    /// request timeout when it is unreachable), so it runs off the actor:
    /// one offline device never holds up the calls to the others, and
    /// concurrent callers for the same view share one attempt.
    func applicationHandle(_ peer: String, client: RemoteClient) async throws -> VeluneApplication {
        try Task.checkCancellation()
        guard !client.isClosed, let endpoint else { throw MobileError.unavailable }
        let key = ViewKey(peer: peer, view: client.viewID)
        if let cached = applications[key] { return cached }
        let attempt: Task<VeluneApplication, Error>
        if let pending = connecting[key] { attempt = pending } else {
            attempt = Task.detached {
                try await withCheckedThrowingContinuation { continuation in
                    DispatchQueue.global(qos: .userInitiated).async {
                        continuation.resume(with: Result { try endpoint.connect(peerId: peer, viewId: key.view) })
                    }
                }
            }
            connecting[key] = attempt
        }
        let application: VeluneApplication
        do { application = try await attempt.value } catch { connecting[key] = nil; throw error }
        connecting[key] = nil
        if let cached = applications[key] { return cached }
        applications[key] = application
        return application
    }

    func activity(client: RemoteClient, peers: Set<String>, foreground: Bool) throws {
        try Task.checkCancellation()
        guard !client.isClosed else { return }
        let viewID = client.viewID
        let previous = windows[viewID]?.peers ?? []
        windows[viewID] = (peers, foreground)
        for affected in previous.union(peers) { try updateActivity(affected) }
    }

    private func updateActivity(_ peer: String) throws {
        let views = windows.values.filter { $0.peers.contains(peer) }
        try endpoint?.setControllerActivity(peerId: peer, selected: !views.isEmpty, foreground: views.contains { $0.foreground })
    }

    func release(viewID: String) async {
        for key in applications.keys.filter({ $0.view == viewID }) {
            if let app = applications.removeValue(forKey: key) { Self.release(app) }
        }
        for previous in windows.removeValue(forKey: viewID)?.peers ?? [] {
            let work = await ProblemStore.shared.begin()
            do { try updateActivity(previous) }
            catch { await ProblemStore.shared.record(error, source: "关闭窗口", origin: .device(previous), work: work) }
        }
    }

    private static func release(_ app: VeluneApplication) {
        Task.detached {
            let work = await ProblemStore.shared.begin()
            do { try app.releaseView() }
            catch { await ProblemStore.shared.record(error, source: "关闭窗口", work: work) }
        }
    }

    private func reportNetwork(_ path: NWPath) throws {
        networkSequence += 1
        let snapshot = platformNetworkSnapshot(path, sequence: networkSequence)
        _ = try service { try $0.reportNetworkChange(snapshot: snapshot) }
    }

    func revoke(_ peer: String) throws {
        try service { try $0.revokeControl(peerId: peer) }
        applications = applications.filter { $0.key.peer != peer }
    }

    func forget(_ peer: String) throws {
        try service { try $0.forgetDevice(peerId: peer) }
        applications = applications.filter { $0.key.peer != peer }
    }
}

enum MobileError: LocalizedError {
    case unavailable, missingConversation, rejected(String)
    var errorDescription: String? {
        switch self {
        case .unavailable: return L10n.text("远控服务尚未就绪")
        case .missingConversation: return L10n.text("设备没有返回会话")
        case .rejected(let detail): return detail
        }
    }
}

final class RemoteClient: @unchecked Sendable {
    let viewID: String
    private let lifetime = NSLock()
    private var closed = false
    private var calls = 0
    var isClosed: Bool { lifetime.withLock { closed } }
    init(viewID: String = "ios-\(UUID().uuidString)") { self.viewID = viewID }
    func start(name: String) async throws { try await RemoteService.shared.start(name: name) }
    func service<T>(_ body: (VeluneRemoteEndpoint) throws -> T) async throws -> T { try await RemoteService.shared.service(body) }
    func harnessCatalog(_ peer: String) async throws -> [HarnessChoice] {
        try await application(peer, operation: .configurationRead) { try HarnessChoice.catalog($0) }
    }

    /// A new conversation resolves with window and application history; an existing one follows its own settings.
    func composerPlan(_ inputs: ComposerNextTurnInputs, isNew: Bool) -> ComposerPlan? {
        let telemetry = try? RemoteService.shared.resources.telemetry()
        if isNew {
            if let telemetry {
                return telemetry.binding.prepareWindowComposerPlan(
                    prepared: inputs.prepared, choices: inputs.choices, catalog: inputs.catalog, window: inputs.window,
                    application: inputs.application, reusePreference: inputs.reuse)
            }
            return prepareWindowComposerPlan(
                prepared: inputs.prepared, choices: inputs.choices, catalog: inputs.catalog, window: inputs.window,
                application: inputs.application, reusePreference: inputs.reuse)
        }
        if let telemetry {
            return telemetry.binding.prepareComposerPlan(prepared: inputs.prepared, choices: inputs.choices, catalog: inputs.catalog, reusePreference: inputs.reuse)
        }
        return prepareComposerPlan(prepared: inputs.prepared, choices: inputs.choices, catalog: inputs.catalog, reusePreference: inputs.reuse)
    }

    func application<T>(_ peer: String, operation: NativeOperation, _ body: @escaping (VeluneApplication) throws -> T) async throws -> T {
        try Task.checkCancellation()
        try lifetime.withLock {
            guard !closed else { throw CancellationError() }
            calls += 1
        }
        defer {
            if lifetime.withLock({ calls -= 1; return closed && calls == 0 }) { releaseView() }
        }
        let telemetry = try RemoteService.shared.resources.telemetry()
        return try await telemetry.operation(operation) { carrier in
            let application = try await RemoteService.shared.applicationHandle(peer, client: self)
            try Task.checkCancellation()
            guard !isClosed else { throw CancellationError() }
            let traced = try application.withTraceContext(carrier: carrier)
            return try await withCheckedThrowingContinuation { continuation in
                DispatchQueue.global(qos: .userInitiated).async {
                    continuation.resume(with: Result { try body(traced) })
                }
            }
        }
    }
    func activity(peers: Set<String>, foreground: Bool) async throws { try await RemoteService.shared.activity(client: self, peers: peers, foreground: foreground) }
    func revoke(_ peer: String) async throws { try await RemoteService.shared.revoke(peer) }
    func forget(_ peer: String) async throws { try await RemoteService.shared.forget(peer) }
    func close() {
        let needsRelease = lifetime.withLock {
            guard !closed else { return false }
            closed = true
            // A request that reaches the host after release could recreate the view.
            return calls == 0
        }
        if needsRelease { releaseView() }
    }

    private func releaseView() {
        let id = viewID
        Task { await RemoteService.shared.release(viewID: id) }
    }

    deinit { close() }
}

func mobileError(_ error: Error) -> String {
    guard case .Diagnostic(let detail, _, _, _, _, _, _)? = error as? BindingError else { return error.localizedDescription }
    return L10n.diagnostic(detail)
}
