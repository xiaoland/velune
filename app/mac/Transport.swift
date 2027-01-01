import Foundation
import Darwin
import OSLog
import Combine
import VeluneBindings

extension IndexedDirectory {
    var visibleSnapshot: ConfigurationSnapshot? {
        switch self {
        case .complete(let snapshot):
            return snapshot
        case .partial(let snapshot, _):
            return snapshot.conversations.isEmpty ? nil : snapshot
        case .unknown:
            return nil
        }
    }
}

enum ShutdownMode: Equatable, Sendable {
    case idle
    case stoppingWork
    case stoppingWorkForRestart
}

/// Core shutdown is irreversible. Cleanup diagnostics cannot veto termination.
struct ShutdownReceipt: Sendable {
    var telemetryFailure: Error?
}

@MainActor enum MacNativePersistenceGate {
    private(set) static var isEnabled = false
    static func close() { isEnabled = false }
    static func open() { isEnabled = true }
}

enum OperationEffect {
    case reads
    case browsesConversation
    case preparesComposer
    case preparesContinuation
    case writes
    case changesConfiguration
}

final class Transport: @unchecked Sendable {
    let configurationChanged = PassthroughSubject<Void, Never>()
    let stateDirectory: URL
    let isRemote: Bool
    private let open: () throws -> VeluneApplication
    let telemetryResult: Result<ClientTelemetry, Error>
    private let ownsTelemetry: Bool
    private let lock = NSLock()
    private static let logger = Logger(subsystem: "local.velune", category: "transport")
    private var application: VeluneApplication?
    let observations = ConversationObservationDelivery()
    private static func openRetryInterval(after failures: Int) -> TimeInterval {
        min(15 * pow(2, Double(max(failures - 1, 0))), 300)
    }
    private var openFailure: (error: Error, at: Date, count: Int)?
    private struct CachedOpenFailure: Error { let error: Error }
    private var isClosed = false
    private let closingLock = NSLock()
    private var closingRequested = false
    private var isClosing: Bool { closingLock.withLock { closingRequested } }

    #if VELUNE_DEV_CHECKS
    private(set) var deployCloudflareForCheck: (@Sendable (VeluneApplication, CloudflareDeployRequest) throws -> CloudflareDeployResult)?
    var conversationListFailureForCheck: TransportError?
    var catalogFailureForCheck: TransportError?
    var telemetryShutdownFailureForCheck: TransportError?
    var beforeConversationReadForCheck: (@Sendable (String) -> Void)?
    var firstTurnReplyForCheck: (@Sendable (CreatedConversationTurn) -> Void)?

    convenience init(stateDirectory: URL, resourcesDirectory: URL,
                     deployCloudflareForCheck: @escaping @Sendable (VeluneApplication, CloudflareDeployRequest) throws -> CloudflareDeployResult) {
        self.init(stateDirectory: stateDirectory, resourcesDirectory: resourcesDirectory)
        self.deployCloudflareForCheck = deployCloudflareForCheck
    }
    #endif

    init(stateDirectory: URL, resourcesDirectory: URL, enableLocalMCP: Bool = false, mcpSocket: String? = nil) {
        self.stateDirectory = stateDirectory
        isRemote = false
        let result = Result { try ClientTelemetry(home: stateDirectory, platform: "macos", localLogs: true,
            developmentProfile: ProcessInfo.processInfo.environment["VELUNE_TELEMETRY_PROFILE"], runID: ProcessInfo.processInfo.environment["VELUNE_RUN_ID"]) }
        telemetryResult = result
        ownsTelemetry = true
        open = {
            let telemetry = try result.get(); try telemetry.start()
            let application = try VeluneApplication.openWithTelemetry(options: BindingOptions(homeDirectory: stateDirectory.path, resourcesDirectory: resourcesDirectory.path), telemetry: telemetry.binding)
            if enableLocalMCP {
                do {
                    let directory = stateDirectory.appendingPathComponent("remote", isDirectory: true)
                    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                            attributes: [.posixPermissions: 0o700])
                    try application.startLocalMcp(socketPath: mcpSocket,
                                                  helperPath: Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/velune").path,
                                                  identityFile: directory.appendingPathComponent("device-identity").path,
                                                  deviceName: Host.current().localizedName ?? "Mac")
                } catch {
                    Logger(subsystem: "local.velune", category: "mcp").error("本机 MCP 未启动：\(error.localizedDescription, privacy: .public)")
                }
            }
            return application
        }
    }

    init(stateDirectory: URL, telemetry: Result<ClientTelemetry, Error>, composerAuthority: Transport? = nil, remote: @escaping () throws -> VeluneApplication) {
        self.stateDirectory = stateDirectory
        isRemote = true
        telemetryResult = telemetry; ownsTelemetry = false
        open = {
            let application = try remote()
            guard let composerAuthority else { return application }
            let authority = try composerAuthority.withApplication("composerAuthority", .reads, .conversationRead) { $0 }
            return try application.withComposerAuthority(authority: authority)
        }
    }

    private init(source: Transport, viewID: String) {
        stateDirectory = source.stateDirectory
        isRemote = source.isRemote
        telemetryResult = source.telemetryResult
        ownsTelemetry = false
        open = {
            try source.withApplication("openClientView", .reads, .configurationRead) {
                try $0.withClientView(viewId: viewID)
            }
        }
    }

    func clientView(_ id: String) -> Transport { Transport(source: self, viewID: id) }

    func telemetryCoordinator() throws -> ClientTelemetry {
        let telemetry = try telemetryResult.get(); try telemetry.start(); return telemetry
    }

    func openRemoteEndpoint(_ options: BindingRemoteOptions) throws -> VeluneRemoteEndpoint {
        try withApplication("openRemoteEndpoint", .reads, .write) { try VeluneRemoteEndpoint.openWithTelemetry(options: options, application: $0, telemetry: telemetryCoordinator().binding) }
    }

    static func applicationDefault() throws -> Transport {
        let context = try MacExecutionContext.application()
        guard let resources = Bundle.main.resourceURL else { throw TransportError.unavailable }
        let socket = context.metadata.scope.map { "/tmp/velune-mcp-\(geteuid())/\($0).sock" }
        return Transport(stateDirectory: context.stateDirectory, resourcesDirectory: resources,
                         enableLocalMCP: true, mcpSocket: socket)
    }

    func prepareForLaunch() throws {
        try withApplication("prepareForLaunch", .reads, .read) { _ in () }
    }

    func nativeUserMessageEvents() -> VeluneNativeUserMessageEvents? {
        guard !isRemote else { return nil }
        return lock.withLock { application?.nativeUserMessageEvents() }
    }

    func retryOpen() {
        lock.lock(); defer { lock.unlock() }
        openFailure = nil
    }

    func shutdownImpact() throws -> ShutdownImpact? {
        guard let application = lock.withLock({ self.application }) else { return nil }
        do { return try application.shutdownImpact() }
        catch { throw shutdownImpactFailure(error) }
    }

    func waitForShutdownImpactChange(from previous: ShutdownImpact) throws -> VeluneShutdownImpactWait? {
        guard let application = lock.withLock({ self.application }) else { return nil }
        do { return try application.waitForShutdownImpactChange(previous: previous) }
        catch { throw shutdownImpactFailure(error) }
    }

    func shutdownImpactFailure(_ error: Error) -> TransportError {
        logFailure(operation: "shutdownImpact", localCorrelation: nil, error: error)
        return .operation("shutdownImpact", map(error))
    }

    func beginClosing() { closingLock.withLock { closingRequested = true } }

    /// Throws only if the core refused shutdown and can still service requests.
    @discardableResult
    func close(mode: ShutdownMode = .idle) throws -> ShutdownReceipt {
        lock.lock(); defer { lock.unlock() }
        if let application {
            do {
                switch mode {
                case .idle: try application.shutdown()
                case .stoppingWork: try application.shutdownStoppingWork()
                case .stoppingWorkForRestart: try application.shutdownStoppingWorkForRestart()
                }
            } catch {
                closingLock.withLock { closingRequested = false }
                logFailure(operation: "shutdown", localCorrelation: nil, error: error)
                throw TransportError.operation("shutdown", map(error))
            }
        }
        application = nil
        isClosed = true
        guard ownsTelemetry else { return ShutdownReceipt() }
        do {
            try telemetryResult.get().shutdown()
            #if VELUNE_DEV_CHECKS
            if let failure = telemetryShutdownFailureForCheck { throw failure }
            #endif
            return ShutdownReceipt()
        } catch {
            logFailure(operation: "telemetryShutdown", localCorrelation: nil, error: error)
            return ShutdownReceipt(telemetryFailure: error)
        }
    }

    func withProjectEditor<T>(_ edit: (VeluneApplication) throws -> T) throws -> T {
        try withApplication("manageProjectLibrary", .writes, .configurationWrite) { application in
            guard isRemote else { return try edit(application) }
            let editor = try open()
            defer { try? editor.shutdown() }
            return try edit(editor)
        }
    }

    func withApplication<T>(_ operation: String, _ effect: OperationEffect, _ category: NativeOperation, using editor: VeluneApplication? = nil, _ body: (VeluneApplication) throws -> T) throws -> T {
        let correlation = UUID().uuidString
        Self.logger.debug("operation=\(operation, privacy: .public) localCorrelation=\(correlation, privacy: .public) started")
        do {
            let value = try telemetryCoordinator().operation(category) { carrier in
                let application = try lock.withLock {
                    let current = try admittedApplication(operation)
                    return editor ?? current
                }
                return try body(application.withTraceContext(carrier: carrier))
            }
            if effect == .changesConfiguration { configurationChanged.send() }
            return value
        }
        catch {
            if let error = error as? TransportError, error.isSubmissionCancelled { throw error }
            if case .Diagnostic(_, let code, _, _, _, _, _)? = error as? BindingError, code == "submission_cancelled" { throw TransportError.submissionCancelled }
            if let cached = error as? CachedOpenFailure { throw TransportError.operation(operation, map(cached.error)) }
            logFailure(operation: operation, localCorrelation: correlation, error: error); throw TransportError.operation(operation, map(error))
        }
    }

    private func admittedApplication(_ operation: String) throws -> VeluneApplication {
        guard !isClosed else { throw TransportError.operation(operation, .closed) }
        if isClosing {
            throw TransportError.operation(operation, .quitting)
        }
        if let application { return application }
        if let failure = openFailure, Date().timeIntervalSince(failure.at) < Self.openRetryInterval(after: failure.count) {
            throw CachedOpenFailure(error: failure.error)
        }
        do {
            let application = try open()
            self.application = application
            openFailure = nil
            return application
        } catch {
            openFailure = (error, Date(), (openFailure?.count ?? 0) + 1)
            throw error
        }
    }

    private func map(_ error: Error) -> TransportError {
        if let error = error as? TransportError { return error }
        if let error = error as? BindingError { return Self.transportError(for: error) }
        return .rejected(Self.fullFailureDetail(error))
    }

    static func transportError(for error: BindingError) -> TransportError {
        switch error {
        case .Diagnostic(let detail, let code, let phase, let operationID, _, let failureClass, let userFacing):
            return .diagnostic(failureClass: failureClass, detail: detail, code: code, phase: phase, operationID: operationID, userFacing: userFacing)
        }
    }

    private static func fullFailureDetail(_ error: Error) -> String {
        if case .Diagnostic(let detail, _, _, _, _, _, _)? = error as? BindingError { return detail }
        var details: [String] = []
        var visited: Set<ObjectIdentifier> = []
        var retainedCauses: [NSError] = []
        var current: Error? = error
        var depth = 0
        while let cause = current {
            guard depth < 16 else { details.append(L10n.text("原因链超过 16 层，已停止展开。")); break }
            let native = cause as NSError
            guard visited.insert(ObjectIdentifier(native)).inserted else { details.append(L10n.text("原因链出现循环，已停止展开。")); break }
            retainedCauses.append(native)
            details.append(L10n.text("{0}，错误域：{1}（{2}）", String(reflecting: type(of: cause)), native.domain, native.code))
            if Mirror(reflecting: cause).displayStyle != .class { details.append(String(reflecting: cause)) }
            let localized = cause as? LocalizedError
            let description = localized?.errorDescription ?? native.localizedDescription
            details.append(description)
            if let reason = localized?.failureReason ?? native.localizedFailureReason { details.append(L10n.text("原因：{value}", reason)) }
            if let recovery = localized?.recoverySuggestion ?? native.localizedRecoverySuggestion { details.append(L10n.text("建议：{value}", recovery)) }
            current = native.userInfo[NSUnderlyingErrorKey] as? Error
            depth += 1
        }
        return withExtendedLifetime(retainedCauses) { details.joined(separator: "\n") }
    }

    func logFailure(operation: String, localCorrelation: String?, error: Error, categoryOverride: String? = nil) {
        let detail = Self.fullFailureDetail(error)
        let local = localCorrelation.map { " localCorrelation=\($0)" } ?? ""
        if case .Diagnostic(_, let code, let phase, let operationID, _, let failureClass, _)? = error as? BindingError {
            let failureClass = String(describing: failureClass)
            Self.logger.error("operation=\(operation, privacy: .public)\(local, privacy: .public) class=\(failureClass, privacy: .public) code=\(code, privacy: .public) phase=\(phase, privacy: .public) operationId=\(operationID, privacy: .public) detail=\(detail, privacy: .public)")
        } else {
            Self.logger.error("operation=\(operation, privacy: .public)\(local, privacy: .public) category=\(categoryOverride ?? "unknown", privacy: .public) detail=\(detail, privacy: .public)")
        }
    }

}
