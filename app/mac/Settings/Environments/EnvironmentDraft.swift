import Foundation
import VeluneBindings

struct AgentRuntimeDraft {
    let id: String
    let builtIn: Bool
    var kind: RuntimeEnvironmentKind = .ssh
    var name = ""
    var binary = "/usr/bin/ssh"
    var destination = ""
    var port = ""
    var managedHomeRoot = ""
    var remoteResourcesDirectory = ""
    var localCageBinary = ""
    private var sshCageBinary = ""
    var cageLocal = true
    var profileOrInstance = ""
    var allowHostLoopbackTunnel = true
    var endpointURL = ""
    var sandboxID = ""
    private let environmentSettings: RuntimeEnvironmentSettings
    private let enabled: Bool

    var cageBinary: String {
        get { cageLocal ? localCageBinary : sshCageBinary }
        set {
            if cageLocal { localCageBinary = newValue }
            else { sshCageBinary = newValue }
        }
    }

    init(runtime: AgentRuntime? = nil) {
        id = runtime?.id ?? UUID().uuidString.lowercased()
        builtIn = runtime?.builtIn ?? false
        environmentSettings = runtime?.environmentSettings
            ?? RuntimeEnvironmentSettings(proxy: nil, timezone: nil, locale: nil, computeProfile: nil)
        enabled = runtime?.enabled ?? true
        guard let runtime else { return }
        name = runtime.name
        switch runtime.spec {
        case .local:
            kind = .local
        case let .ssh(binary, destination, port, home, resources):
            kind = .ssh
            self.binary = binary
            self.destination = destination
            self.port = port.map(String.init) ?? ""
            managedHomeRoot = home ?? ""
            remoteResourcesDirectory = resources ?? ""
        case let .claudeCageLocal(cageBinary, home, resources):
            kind = .claudeCage
            self.cageBinary = cageBinary
            managedHomeRoot = home ?? ""
            remoteResourcesDirectory = resources ?? ""
        case let .claudeCage(binary, destination, port, home, resources, cageBinary, profile, loopback):
            kind = .claudeCage
            cageLocal = false
            self.binary = binary
            self.destination = destination
            self.port = port.map(String.init) ?? ""
            managedHomeRoot = home ?? ""
            remoteResourcesDirectory = resources ?? ""
            self.cageBinary = cageBinary ?? ""
            profileOrInstance = profile ?? ""
            allowHostLoopbackTunnel = loopback
        case let .cloudflareSandbox(endpointURL, sandboxID, home, resources):
            kind = .cloudflareSandbox
            self.endpointURL = endpointURL
            self.sandboxID = sandboxID
            managedHomeRoot = home ?? ""
            remoteResourcesDirectory = resources ?? ""
        case .cohubRuntime:
            kind = .cohubRuntime
        }
    }

    var usesSSH: Bool { kind == .ssh || (kind == .claudeCage && !cageLocal) }

    var hasRequiredFields: Bool {
        guard optionalRuntimeSetting(name) != nil else { return false }
        switch kind {
        case .claudeCage where cageLocal: return optionalRuntimeSetting(cageBinary) != nil
        case .ssh, .claudeCage: return optionalRuntimeSetting(destination) != nil
        case .cloudflareSandbox: return optionalRuntimeSetting(endpointURL) != nil && optionalRuntimeSetting(sandboxID) != nil
        case .local: return true
        case .cohubRuntime: return false
        }
    }

    func runtime() throws -> AgentRuntime {
        let spec: RuntimeEnvironmentSpec
        let home = optionalRuntimeSetting(managedHomeRoot)
        let resources = optionalRuntimeSetting(remoteResourcesDirectory)
        switch kind {
        case .local:
            spec = .local
        case .ssh:
            spec = .ssh(
                binary: binary, destination: destination, port: try parsePort(),
                managedHomeRoot: home, remoteResourcesDirectory: resources
            )
        case .claudeCage where cageLocal:
            guard let cageBinary = optionalRuntimeSetting(cageBinary) else {
                throw AgentRuntimeFormError(message: L10n.text("请填写执行设备上 Cage 程序的绝对路径。"))
            }
            spec = .claudeCageLocal(cageBinary: cageBinary, managedHomeRoot: home, remoteResourcesDirectory: resources)
        case .claudeCage:
            spec = .claudeCage(
                binary: binary, destination: destination, port: try parsePort(),
                managedHomeRoot: home, remoteResourcesDirectory: resources,
                cageBinary: optionalRuntimeSetting(cageBinary), profileOrInstance: optionalRuntimeSetting(profileOrInstance),
                allowHostLoopbackTunnel: allowHostLoopbackTunnel
            )
        case .cloudflareSandbox:
            spec = .cloudflareSandbox(
                endpointUrl: endpointURL.trimmingCharacters(in: .whitespacesAndNewlines),
                sandboxId: sandboxID.trimmingCharacters(in: .whitespacesAndNewlines),
                managedHomeRoot: home, remoteResourcesDirectory: resources
            )
        case .cohubRuntime:
            throw AgentRuntimeFormError(message: L10n.text("Cohub 运行时随 Cohub 账号的 Space 自动出现，无需手动添加。"))
        }
        return AgentRuntime(id: id, name: name, spec: spec, environmentSettings: environmentSettings, builtIn: builtIn, enabled: enabled)
    }

    private func parsePort() throws -> UInt16? {
        guard let value = optionalRuntimeSetting(port) else { return nil }
        guard let parsed = UInt16(value), parsed > 0 else {
            throw AgentRuntimeFormError(message: L10n.text("SSH 端口必须是 1 至 65535 的整数。"))
        }
        return parsed
    }
}

struct AgentRuntimeGovernanceDraft {
    var httpProxy: String
    var httpsProxy: String
    var allProxy: String
    var noProxy: String
    var timezone: String
    var locale: String
    var instanceType: String
    var cpuCores: String
    var memoryMiB: String
    var diskGiB: String
    private let original: RuntimeEnvironmentSettings

    init(settings: RuntimeEnvironmentSettings) {
        original = settings
        httpProxy = settings.proxy?.httpProxy ?? ""
        httpsProxy = settings.proxy?.httpsProxy ?? ""
        allProxy = settings.proxy?.allProxy ?? ""
        noProxy = settings.proxy?.noProxy ?? ""
        timezone = settings.timezone ?? ""
        locale = settings.locale ?? ""
        instanceType = settings.computeProfile?.instanceType ?? ""
        cpuCores = settings.computeProfile?.cpuCores.map(String.init) ?? ""
        memoryMiB = settings.computeProfile?.memoryMib.map(String.init) ?? ""
        diskGiB = settings.computeProfile?.diskGib.map(String.init) ?? ""
    }

    func settings(capabilities: RuntimeCapabilitiesSummary) throws -> RuntimeEnvironmentSettings {
        var settings = original
        if capabilities.supportsProxy {
            let proxy = RuntimeProxySettings(
                httpProxy: optionalRuntimeSetting(httpProxy), httpsProxy: optionalRuntimeSetting(httpsProxy),
                allProxy: optionalRuntimeSetting(allProxy), noProxy: optionalRuntimeSetting(noProxy)
            )
            settings.proxy = [proxy.httpProxy, proxy.httpsProxy, proxy.allProxy, proxy.noProxy].contains { $0 != nil }
                ? proxy : nil
        }
        if capabilities.supportsTimezone { settings.timezone = optionalRuntimeSetting(timezone) }
        if capabilities.supportsLocale { settings.locale = optionalRuntimeSetting(locale) }
        if capabilities.resizeCompute {
            let profile = RuntimeComputeProfile(
                instanceType: optionalRuntimeSetting(instanceType),
                cpuCores: try positiveNumber(cpuCores, label: L10n.text("CPU 核数")),
                memoryMib: try positiveNumber(memoryMiB, label: L10n.text("内存")),
                diskGib: try positiveNumber(diskGiB, label: L10n.text("磁盘容量"))
            )
            settings.computeProfile = profile.instanceType == nil && profile.cpuCores == nil
                && profile.memoryMib == nil && profile.diskGib == nil ? nil : profile
        }
        return settings
    }

    private func positiveNumber(_ text: String, label: String) throws -> UInt32? {
        guard let value = optionalRuntimeSetting(text) else { return nil }
        guard let number = UInt32(value), number > 0 else {
            throw AgentRuntimeFormError(message: L10n.text("{0}必须是 1 至 {1} 的整数。", label, UInt32.max))
        }
        return number
    }
}

func optionalRuntimeSetting(_ value: String) -> String? {
    let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
    return trimmed.isEmpty ? nil : trimmed
}

private struct AgentRuntimeFormError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

extension AgentRuntimeSummary {
    var localizedName: String { builtIn ? L10n.text(name) : name }
}

extension WorkspaceProjection {
    var localizedRuntimeName: String { runtimeKind == .local ? L10n.text(runtimeName) : runtimeName }
}

extension RuntimeEnvironmentKind {
    var runtimeTitle: String {
        switch self {
        case .local: L10n.text("本地环境")
        case .ssh: "SSH"
        case .claudeCage: "Claude Cage"
        case .cloudflareSandbox: "Cloudflare Sandbox"
        case .cohubRuntime: L10n.text("Cohub 运行时")
        }
    }
}

extension RuntimeEnvironmentSpec {
    var settingsConnectionValue: String {
        if case let .claudeCageLocal(binary, _, _) = self { return binary }
        return connectionSummary
    }

    var connectionSummary: String {
        func sshAddress(_ destination: String, _ port: UInt16?) -> String {
            port.map { "\(destination):\($0)" } ?? destination
        }
        switch self {
        case .local: return L10n.text("本机")
        case .claudeCageLocal: return L10n.text("本机 Cage")
        case let .claudeCage(_, destination, port, _, _, _, _, _):
            return L10n.text("SSH（{value}）", sshAddress(destination, port))
        case let .ssh(_, destination, port, _, _):
            return sshAddress(destination, port)
        case let .cloudflareSandbox(endpoint, _, _, _):
            return endpoint
        case let .cohubRuntime(_, runtimeId):
            return L10n.text("Cohub 运行时 {value}", runtimeId)
        }
    }
}

extension RuntimeEnvironmentSettings {
    var governanceOptions: [String] {
        var parts: [String] = []
        if let proxy, [proxy.httpProxy, proxy.httpsProxy, proxy.allProxy, proxy.noProxy].contains(where: { $0 != nil }) {
            parts.append(L10n.text("网络代理"))
        }
        if let timezone { parts.append(timezone) }
        if let locale { parts.append(locale) }
        if let compute = computeProfile?.runtimeSummary { parts.append(compute) }
        return parts
    }
}

extension RuntimeComputeProfile {
    var runtimeSummary: String? {
        let memory = memoryMib.map { $0.isMultiple(of: 1024) ? "\($0 / 1024) GiB" : "\($0) MiB" }
        let capacity = [cpuCores.map { L10n.text("{value} 核", $0) }, memory].compactMap { $0 }.joined(separator: " / ")
        let parts = [instanceType, capacity.isEmpty ? nil : capacity, diskGib.map { L10n.text("磁盘 {value} GiB", $0) }].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: L10n.text("，"))
    }
}

extension RuntimeLifecycleState {
    var runtimeTitle: String {
        switch self {
        case .running: L10n.text("运行中")
        case .stopped: L10n.text("已停止")
        case .hibernated: L10n.text("休眠")
        case .starting: L10n.text("启动中")
        case .stopping: L10n.text("停止中")
        case .unknown: L10n.text("状态未知")
        }
    }
}

extension RuntimeLifecycleAction {
    var runtimeTitle: String {
        switch self {
        case .start: L10n.text("启动")
        case .stop: L10n.text("停止")
        case .restart: L10n.text("重启")
        }
    }
}

enum AgentRuntimeEditorRequest {
    case connection(AgentRuntime)
    case governance(AgentRuntime, RuntimeCapabilitiesSummary, RuntimeConfigurationReconciliation? = nil)
    case credential(AgentRuntimeSummary)

    var title: String {
        switch self {
        case .connection(let runtime): L10n.text("编辑「{value}」的连接", runtime.name)
        case .governance(let runtime, _, _): L10n.text("「{value}」的环境配置", runtime.builtIn ? L10n.text(runtime.name) : runtime.name)
        case .credential(let runtime): L10n.text("管理「{value}」的 Bearer 凭据", runtime.localizedName)
        }
    }
}
