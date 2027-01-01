import Foundation
import Combine
import VeluneBindings

struct MCPGatewayConfiguration: Equatable {
    let gatewayID: String
    let mcpURL: URL

    var core: McpGatewayConfig { McpGatewayConfig(mcpUrl: mcpURL.absoluteString, gatewayId: gatewayID) }

    init?(gatewayID: String, mcpAddress: String) {
        guard let config = try? normalizeMcpGateway(config: McpGatewayConfig(mcpUrl: mcpAddress, gatewayId: gatewayID)) else { return nil }
        self.init(config)
    }

    init?(_ config: McpGatewayConfig) {
        guard let url = URL(string: config.mcpUrl) else { return nil }
        gatewayID = config.gatewayId
        mcpURL = url
    }
}

@MainActor final class MCPSessionSharing: ObservableObject {
    private enum PreferenceKey {
        static let gateway = "ChatGPTSessionShareGateway"
        static let address = "ChatGPTSessionShareMCPAddress"
        static let consentedGateway = "MCPConsentedGateway"
        static let enabled = "ChatGPTSessionShareEnabled"
        static let deviceControl = "MCPSessionControlEnabled"
        static let deviceConfiguration = "MCPDeviceConfigurationEnabled"
    }

    @Published private(set) var configuration: MCPGatewayConfiguration?
    @Published private(set) var enabled = false
    @Published private(set) var revision: UInt64?
    @Published private(set) var activeTarget: LocalSessionShareTarget?
    @Published private(set) var deviceControlEnabled = false
    @Published private(set) var deviceConfigurationEnabled = false
    @Published private(set) var configurationRestoreFailure: String?
    @Published private(set) var controlRestoreFailure: String?
    @Published private(set) var busy = false

    private var identityRevision: UInt64?
    private let endpoint: RemoteEndpointBox
    private let defaults: UserDefaults

    var statusText: String {
        Self.statusText(configured: configuration != nil, enabled: enabled, deviceControl: deviceControlEnabled,
                        deviceConfiguration: deviceConfigurationEnabled, targetTitle: activeTarget?.title)
    }

    static func statusText(configured: Bool, enabled: Bool, deviceControl: Bool,
                           deviceConfiguration: Bool, targetTitle: String?) -> String {
        guard configured else { return L10n.text("尚未配置网关") }
        guard enabled else { return L10n.text("已配置，当前关闭") }
        if deviceControl && deviceConfiguration { return L10n.text("已开启，可控制所有会话并管理设备配置") }
        if deviceControl { return L10n.text("已开启，可控制本机所有会话") }
        let session = targetTitle.map { L10n.text("正在共享“{value}”", $0) }
        if deviceConfiguration {
            return session.map { L10n.text("已开启，可管理设备配置，{value}", $0) } ?? L10n.text("已开启，可管理设备配置")
        }
        return session ?? L10n.text("已开启")
    }

    var legacyConfiguration: MCPGatewayConfiguration? {
        MCPGatewayConfiguration(
            gatewayID: defaults.string(forKey: PreferenceKey.gateway) ?? "",
            mcpAddress: defaults.string(forKey: PreferenceKey.address) ?? ""
        )
    }

    init(endpoint: RemoteEndpointBox, defaults: UserDefaults = .standard) {
        self.endpoint = endpoint
        self.defaults = defaults
    }

    nonisolated static func migrateLegacy(
        _ legacy: MCPGatewayConfiguration?, from snapshot: RemoteServiceSnapshot, endpoint: VeluneRemoteEndpoint
    ) throws -> RemoteServiceSnapshot {
        guard snapshot.mcpGateway.config == nil, snapshot.mcpGateway.revision == 0,
              let legacy, legacy.gatewayID != snapshot.deviceId else { return snapshot }
        do {
            _ = try endpoint.updateMcpGateway(config: legacy.core, expectedRevision: 0)
        } catch BindingError.Diagnostic(_, "configuration_conflict", "remote", _, _, _, _) {
        }
        return try endpoint.readState()
    }

    func apply(_ state: McpGatewayState) {
        guard revision.map({ state.revision > $0 }) ?? true else { return }
        let next = state.config.flatMap(MCPGatewayConfiguration.init)
        if revision == nil {
            let consent = defaults.string(forKey: PreferenceKey.consentedGateway)
            let legacyMatches = state.revision == 1 && next != nil && next == legacyConfiguration
            let savedConsent = next.map { Self.consent(for: $0, revision: state.identityRevision) }
            if let savedConsent, consent == savedConsent || (consent == nil && legacyMatches) {
                defaults.set(savedConsent, forKey: PreferenceKey.consentedGateway)
                enabled = defaults.bool(forKey: PreferenceKey.enabled)
            } else if next != nil || state.revision != 0 {
                clearAccess()
                saveEnabled(false)
            }
        } else if identityRevision != state.identityRevision {
            clearAccess()
            saveEnabled(false)
        }
        configuration = next
        identityRevision = state.identityRevision
        revision = state.revision
    }

    func configure(_ configuration: MCPGatewayConfiguration, expectedRevision: UInt64) async throws {
        try await update {
            let endpoint = self.endpoint
            let saved = try await Task.detached {
                guard let opened = endpoint.value else { throw SharingError.serviceUnavailable }
                return try opened.updateMcpGateway(config: configuration.core, expectedRevision: expectedRevision)
            }.value
            self.apply(saved)
            guard self.identityRevision == saved.identityRevision else { throw SharingError.gatewayChanged }
            self.saveEnabled(true)
        }
    }

    func setEnabled(_ enabled: Bool) async throws {
        try await update {
            if enabled {
                guard self.configuration != nil else { throw SharingError.notConfigured }
            } else {
                try await self.revokeGatewayAccess()
            }
            self.saveEnabled(enabled)
        }
    }

    func share(_ target: LocalSessionShareTarget, read: Bool, send: Bool, stop: Bool) async throws {
        try await update {
            guard self.enabled, let gatewayID = self.configuration?.gatewayID, let revision = self.revision, let identity = self.identityRevision else {
                throw SharingError.disabled
            }
            let session = BindingSessionShare(runtimeId: target.runtimeID, conversationId: target.conversationID,
                                              read: read, send: send, stop: stop)
            let endpoint = self.endpoint
            try await Task.detached {
                guard let opened = endpoint.value else { throw SharingError.serviceUnavailable }
                _ = try opened.shareSessionsWithGateway(gatewayId: gatewayID, sessions: [session], expectedGatewayRevision: revision)
            }.value
            guard self.identityRevision == identity else { throw SharingError.gatewayChanged }
            self.activeTarget = target
        }
    }

    func restoreGatewayAccess() async {
        guard enabled, !busy else { return }
        if !deviceControlEnabled, defaults.bool(forKey: PreferenceKey.deviceControl) {
            do {
                try await setDeviceControl(true)
            } catch {
                controlRestoreFailure = error.localizedDescription
            }
        }
        if enabled, !busy, !deviceConfigurationEnabled, defaults.bool(forKey: PreferenceKey.deviceConfiguration) {
            do {
                try await setDeviceConfiguration(true)
            } catch {
                configurationRestoreFailure = error.localizedDescription
            }
        }
    }

    func setDeviceControl(_ enabled: Bool) async throws {
        try await update {
            guard enabled == false || self.enabled, let gatewayID = self.configuration?.gatewayID, let revision = self.revision, let identity = self.identityRevision else {
                throw SharingError.disabled
            }
            let endpoint = self.endpoint
            try await Task.detached {
                guard let opened = endpoint.value else { throw SharingError.serviceUnavailable }
                if enabled {
                    _ = try opened.allowMcpSessionControl(gatewayId: gatewayID, expectedGatewayRevision: revision)
                } else {
                    try opened.revokeMcpSessionControl(gatewayId: gatewayID)
                }
            }.value
            guard self.identityRevision == identity else { throw SharingError.gatewayChanged }
            self.deviceControlEnabled = enabled
            self.defaults.set(enabled, forKey: PreferenceKey.deviceControl)
            self.controlRestoreFailure = nil
        }
    }

    func setDeviceConfiguration(_ enabled: Bool) async throws {
        try await update {
            guard enabled == false || self.enabled, let gatewayID = self.configuration?.gatewayID, let revision = self.revision, let identity = self.identityRevision else {
                throw SharingError.disabled
            }
            let endpoint = self.endpoint
            try await Task.detached {
                guard let opened = endpoint.value else { throw SharingError.serviceUnavailable }
                if enabled {
                    _ = try opened.allowMcpDeviceConfiguration(gatewayId: gatewayID, expectedGatewayRevision: revision)
                } else {
                    try opened.revokeMcpDeviceConfiguration(gatewayId: gatewayID)
                }
            }.value
            guard self.identityRevision == identity else { throw SharingError.gatewayChanged }
            self.deviceConfigurationEnabled = enabled
            self.defaults.set(enabled, forKey: PreferenceKey.deviceConfiguration)
            self.configurationRestoreFailure = nil
        }
    }

    func revoke() async throws {
        try await update { try await self.revokeActiveShare() }
    }

    private func update(_ operation: () async throws -> Void) async throws {
        guard !busy else { throw SharingError.busy }
        busy = true
        defer { busy = false }
        try await operation()
    }

    private static func consent(for configuration: MCPGatewayConfiguration, revision: UInt64) -> String {
        "\(revision):\(configuration.gatewayID)"
    }

    private func saveEnabled(_ enabled: Bool) {
        if enabled, let configuration, let identityRevision {
            defaults.set(Self.consent(for: configuration, revision: identityRevision), forKey: PreferenceKey.consentedGateway)
        }
        defaults.set(enabled, forKey: PreferenceKey.enabled)
        self.enabled = enabled
    }

    private func revokeGatewayAccess() async throws {
        if let gatewayID = configuration?.gatewayID, endpoint.value != nil || activeTarget != nil || deviceControlEnabled || deviceConfigurationEnabled {
            let endpoint = endpoint
            try await Task.detached {
                guard let opened = endpoint.value else { throw SharingError.serviceUnavailable }
                try opened.revokeMcpGatewayAccess(gatewayId: gatewayID)
            }.value
        }
        clearAccess()
    }

    private func clearAccess() {
        activeTarget = nil
        deviceControlEnabled = false
        deviceConfigurationEnabled = false
        defaults.set(false, forKey: PreferenceKey.deviceControl)
        defaults.set(false, forKey: PreferenceKey.deviceConfiguration)
        controlRestoreFailure = nil
        configurationRestoreFailure = nil
    }

    private func revokeActiveShare() async throws {
        guard activeTarget != nil, let gatewayID = configuration?.gatewayID else { return }
        let endpoint = endpoint
        try await Task.detached {
            guard let opened = endpoint.value else { throw SharingError.serviceUnavailable }
            try opened.revokeGatewaySessionShare(gatewayId: gatewayID)
        }.value
        activeTarget = nil
    }

    private enum SharingError: LocalizedError {
        case notConfigured, disabled, serviceUnavailable, busy, gatewayChanged

        var errorDescription: String? {
            switch self {
            case .notConfigured: L10n.text("请先完成 MCP 共享配置。")
            case .disabled: L10n.text("请先在「设置 → 设备」开启 MCP 会话共享。")
            case .serviceUnavailable: L10n.text("本机远程服务尚未就绪，请稍后重试。")
            case .gatewayChanged: L10n.text("MCP 网关已更新，请核对配置后再操作。")
            case .busy: L10n.text("正在更新 MCP 共享，请稍后重试。")
            }
        }
    }
}
