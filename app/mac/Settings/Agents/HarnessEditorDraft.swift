import Foundation
import VeluneBindings

@MainActor
final class HarnessEditorDraft {
    let store: DeviceStore
    let instance: RuntimeInstance?
    let fixesEnvironment: Bool
    var types: [RuntimeTypeDescriptor] { store.runtimeTypes }

    init(store: DeviceStore, instance: RuntimeInstance?, startingEnvironmentID: String?, startingType: RuntimeKind?, fixesEnvironment: Bool) {
        self.store = store
        self.instance = instance
        self.fixesEnvironment = fixesEnvironment
        name = instance?.name ?? ""
        enabled = instance?.enabled ?? true
        if let instance {
            typeID = instance.typeId
        } else if let startingType, types.contains(where: { $0.id == startingType }) {
            typeID = startingType
        } else if let startingEnvironmentID,
                  store.executionEnvironments.contains(where: { $0.id == startingEnvironmentID && $0.kind == .claudeCage }),
                  types.contains(where: { $0.id == .claudeCode }) {
            typeID = .claudeCode
        } else {
            typeID = types.first?.id
        }
        if instance == nil && name.isEmpty { name = descriptor?.name ?? "" }
        settings = (legacy ? instance : store.agentSummaries.first { $0.id == instance?.id }?.instance)?.settings ?? [:]
        showsAdvancedEndpointFields = Self.cohubAdvancedFieldKeys.contains {
            !(settings[$0] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    var name = ""
    var enabled = true
    var typeID: RuntimeKind?
    var settings: [String: String] = [:]
    // Search is serialized in place of a path. Keep the unsaved path in this
    // type's draft while the picker temporarily hides the path field.
    private var fixedPaths: [String: String] = [:]

    func setSearch(_ search: Bool, for field: SettingField) {
        let value = settings[field.key] ?? field.value
        guard search != (value == "search") else { return }
        if search {
            fixedPaths[field.key] = value
            settings[field.key] = "search"
        } else {
            settings[field.key] = fixedPaths[field.key] ?? ""
        }
    }

    var draftID = UUID().uuidString
    /// Type-specific edits belong to this form, while identity and execution stay shared.
    var typeDrafts: [RuntimeKind: TypeDraft] = [:]
    var execution: ExecutionLoad = .loading
    var home: HomeChoice = .inherit
    var homePath = ""
    var runtimeID: String?
    var savedBinding: AgentHarnessBindingSummary?
    var remoteRoot = ""
    /// Where the saved instance's managed HOME is, for revealing it.
    var managedHome: String?
    var launchArguments: [LaunchArgument] = []
    var environment: [EnvironmentEntry] = []
    var newConversationMode: NewConversationMode = .lastChosen
    var newConversationChoice = TurnChoice()
    var showsAdvancedEndpointFields = false
    var savedExecution: RuntimeExecution?
    /// How the instance chooses the starting configuration for new conversations.
    enum NewConversationMode: Int, CaseIterable {
        case lastChosen, runtimeDefault, chosen
        var title: String {
            switch self {
            case .lastChosen: L10n.text("上次的选择")
            case .runtimeDefault: L10n.text("代理默认")
            case .chosen: L10n.text("指定")
            }
        }
    }
    struct TypeDraft {
        var settings: [String: String] = [:]
        var fixedPaths: [String: String] = [:]
        var arguments: [LaunchArgument] = []
        var environment: [EnvironmentEntry] = []
        var newConversation: NewConversationChoice = .lastChosen
    }
    var executionReady: Bool { if case .ready = execution { return true }; return false }
    var newConversationSelection: NewConversationChoice {
        switch newConversationMode {
        case .lastChosen: .lastChosen
        case .runtimeDefault: .chosen(choice: TurnChoice())
        case .chosen: .chosen(choice: newConversationChoice)
        }
    }
    func restoreNewConversation(_ choice: NewConversationChoice) {
        newConversationChoice = TurnChoice()
        switch choice {
        case .lastChosen: newConversationMode = .lastChosen
        case .chosen(let choice) where choice == TurnChoice(): newConversationMode = .runtimeDefault
        case .chosen(let choice): newConversationMode = .chosen; newConversationChoice = choice
        }
    }
    func selectType(_ selected: RuntimeKind?) {
        guard let selected, selected != typeID else { return }
        if let typeID {
            typeDrafts[typeID] = TypeDraft(settings: settings, fixedPaths: fixedPaths, arguments: launchArguments, environment: environment,
                                           newConversation: newConversationSelection)
        }
        let draft = typeDrafts[selected] ?? TypeDraft()
        if instance == nil && (name.isEmpty || name == descriptor?.name) {
            name = types.first { $0.id == selected }?.name ?? ""
        }
        typeID = selected
        settings = draft.settings
        fixedPaths = draft.fixedPaths
        launchArguments = draft.arguments
        environment = draft.environment
        restoreNewConversation(draft.newConversation)
    }
    struct LaunchArgument { var value = "" }
    struct EnvironmentEntry { var name = ""; var value = "" }
    var location: LocationChoice = .local
    var sshBinary = "/usr/bin/ssh"
    var sshDestination = ""
    var sshPort = ""
    var remoteResources = ""
    enum ExecutionLoad { case loading, failed(String), ready }
    enum HomeChoice: Int, CaseIterable {
        case inherit, existing, managed
        var title: String {
            switch self {
            case .inherit: L10n.text("继承当前用户")
            case .existing: L10n.text("指定目录")
            case .managed: L10n.text("由 Velune 管理")
            }
        }
    }
    enum LocationChoice: Int { case local, ssh }
    var descriptor: RuntimeTypeDescriptor? { types.first { $0.id == typeID } }
    var legacy: Bool { store.isPreview }
    var selectedRuntime: AgentRuntimeSummary? { store.executionEnvironments.first { $0.id == runtimeID } }
    /// Paths of a remote instance are on its machine: typed, not chosen or discovered here.
    var remote: Bool { store.peerID != nil || (legacy ? location == .ssh : selectedRuntime?.kind != .local) }
    var legacySSH: Bool { legacy && location == .ssh }
    var canInspectSavedExecution: Bool { executionReady && savedBinding != .legacyUnresolved }
    var sshBinaryField: SettingField {
        SettingField(key: "sshBinary", label: L10n.text("SSH 程序"), kind: .filePath, required: true, value: "", options: [],
                     help: L10n.text("本机 OpenSSH 客户端的绝对路径。"))
    }
    var sshDestinationField: SettingField {
        SettingField(key: "sshDestination", label: L10n.text("主机"), kind: .text, required: true, value: "", options: [],
                     help: L10n.text("OpenSSH 主机名或 ~/.ssh/config 中的别名。连接不交互：请预先完成登录认证与主机信任；不转发认证 agent。"))
    }
    var sshPortField: SettingField {
        SettingField(key: "sshPort", label: L10n.text("端口"), kind: .text, required: false, value: "", options: [], help: L10n.text("留空使用 SSH 配置中的端口。"))
    }
    var remoteResourcesField: SettingField {
        SettingField(key: "remoteResources", label: L10n.text("远端辅助目录"), kind: .text, required: descriptor?.remoteResources == true, value: "", options: [],
                     help: L10n.text("执行机器上的绝对目录，Velune 首次使用时在其中放入读取会话等所需的辅助程序；应独立于代理目录。"))
    }
    var transportExecution: RuntimeTransport? {
        guard legacySSH else { return .local }
        let binary = MacPath.normalized(sshBinary, field: sshBinaryField, remote: store.peerID != nil)
        let destination = sshDestination.trimmingCharacters(in: .whitespacesAndNewlines)
        let portText = sshPort.trimmingCharacters(in: .whitespacesAndNewlines)
        let port = UInt16(portText)
        guard binary.hasPrefix("/"), !destination.isEmpty, !destination.hasPrefix("-"), !destination.contains(where: { $0.isWhitespace }),
              portText.isEmpty || (port ?? 0) > 0 else { return nil }
        return .ssh(binary: binary, destination: destination, port: portText.isEmpty ? nil : port)
    }
    /// `nil` when invalid; the inner value is what is saved.
    var remoteResourcesExecution: String?? {
        guard legacySSH else { return .some(nil) }
        let path = remoteResources.trimmingCharacters(in: .whitespacesAndNewlines)
        if path.isEmpty { return descriptor?.remoteResources == true ? nil : .some(nil) }
        return path.hasPrefix("/") && !path.contains("\0") ? .some(path) : nil
    }
    static let cohubAdvancedFieldKeys: Set<String> = ["apiBaseUrl", "webBaseUrl", "wsUrl", "authIssuer", "authClientId", "authResource", "authScope"]
    /// A managed HOME holds the runtime directory, so that field goes away.
    var fields: [SettingField] { (descriptor?.fields ?? []).filter { !(home == .managed && $0.key == "agentDir") && !["automaticNaming", "automaticNamingModel", "automaticNamingPrompt"].contains($0.key) } }
    var primaryFields: [SettingField] { fields.filter { !Self.cohubAdvancedFieldKeys.contains($0.key) } }
    var advancedFields: [SettingField] { fields.filter { Self.cohubAdvancedFieldKeys.contains($0.key) } }
    var homeField: SettingField {
        SettingField(key: "home", label: L10n.text("HOME 目录"), kind: remote ? .text : .directoryPath, required: true, value: "", options: [],
                     help: remote ? L10n.text("执行机器上的绝对目录。") : nil)
    }
    var remoteRootField: SettingField {
        SettingField(key: "remoteRoot", label: L10n.text("远端根目录"), kind: .text, required: true, value: "", options: [],
                     help: L10n.text("执行机器上的绝对目录；Velune 在其下为此实例建立 HOME。"))
    }
    var homePolicy: HarnessHomePolicy? {
        let absolute = { (value: String) in value.hasPrefix("/") && !value.contains("\0") }
        switch home {
        case .inherit: return .inherit
        case .existing:
            guard MacPath.isValid(homePath, field: homeField, remote: remote) else { return nil }
            let path = MacPath.normalized(homePath, field: homeField, remote: remote)
            if !legacy, remote { return path.isEmpty ? nil : .existing(path: path) }
            return absolute(path) ? .existing(path: path) : nil
        case .managed: return .managed
        }
    }
    var legacyExecution: RuntimeExecution? {
        guard legacy, let homePolicy, let transport = transportExecution, let remoteResources = remoteResourcesExecution else { return nil }
        let home: RuntimeHome
        switch homePolicy {
        case .inherit: home = .inherit
        case .existing(let path): home = .existing(path: path)
        case .managed:
            let root = remoteRoot.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !legacySSH || (root.hasPrefix("/") && !root.contains("\0")) else { return nil }
            home = .managed(remoteRoot: legacySSH ? root : nil)
        }
        return RuntimeExecution(transport: transport, home: home, remoteResourcesDirectory: remoteResources)
    }
    var binding: HarnessRuntimeBinding? {
        guard !legacy, let selectedRuntime, let homePolicy else { return nil }
        return .bound(runtimeId: selectedRuntime.id, home: homePolicy)
    }
    /// Blank rows are dropped; a variable needs a name without "=".
    var launch: AcpLaunch? {
        var variables: [String: String] = [:]
        for entry in environment {
            let name = entry.name.trimmingCharacters(in: .whitespacesAndNewlines)
            if name.isEmpty && entry.value.isEmpty { continue }
            guard !name.isEmpty, !name.contains("="), variables[name] == nil else { return nil }
            variables[name] = entry.value
        }
        return AcpLaunch(args: launchArguments.map(\.value).filter { !$0.isEmpty }, environment: variables)
    }
    static func isDirectory(_ field: SettingField) -> Bool {
        field.key == "agentDir" || field.key == "sessionDir"
    }

    var supportsNaming: Bool { descriptor?.supportsAutomaticNaming == true }

    var problem: String? {
        guard executionReady else { return L10n.text("请先读取运行环境。") }
        guard !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return L10n.text("请填写代理名称。") }
        guard let descriptor else { return L10n.text("请选择代理类型。") }
        if legacyExecution == nil && binding == nil {
            if !legacy, selectedRuntime == nil { return L10n.text("请选择运行环境。") }
            if transportExecution == nil { return L10n.text("请检查 SSH 程序的绝对路径、主机名和端口（1–65535）。") }
            if remoteResourcesExecution == nil { return L10n.text("请填写远端辅助目录的绝对路径。") }
            if homePolicy == nil { return L10n.text("请在「HOME」中指定有效的目录。") }
            return L10n.text("请在「HOME」中填写远端根目录的绝对路径。")
        }
        if enabled {
            for field in fields {
                let value = settings[field.key] ?? field.value
                if field.required && value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    return L10n.text("请填写「{value}」。", L10n.text(field.label))
                }
                if !validFieldPath(field) {
                    return remote ? L10n.text("「{value}」必须是执行机器上的绝对路径。", L10n.text(field.label)) : L10n.text("「{value}」请用绝对路径或 ~/ 开头的路径。", L10n.text(field.label))
                }
            }
        }
        if descriptor.launchOptions, launch == nil { return L10n.text("请检查环境变量名，名称不能为空、重复或包含“=”。") }
        if enabled, settings["automaticNaming"] == "true",
           !store.gateway.providers.contains(where: { $0.models.contains { $0.recordKey == settings["automaticNamingModel"] } }) {
            return L10n.text("请在「自动命名」中选择可用的模型。")
        }
        return nil
    }

    func validFieldPath(_ field: SettingField) -> Bool {
        if (settings[field.key] ?? field.value) == "search" {
            return field.executableDiscovery != nil
        }
        // Local on a paired device uses that device's path syntax. Its Core validates the path.
        if store.peerID != nil && !legacy && selectedRuntime?.capabilities.workspacePaths == .host { return true }
        return MacPath.isValid(settings[field.key] ?? field.value, field: field, remote: remote)
    }

    var runtimeAuthConfigurationChanged: Bool {
        guard let instance else { return false }
        if legacy {
            if legacyExecution != savedExecution { return true }
        } else {
            guard let selectedRuntime, let homePolicy,
                  savedBinding == .bound(runtimeId: selectedRuntime.id, home: homePolicy) else { return true }
        }
        let savedSettings = legacy ? instance.settings : store.agentSummaries.first { $0.id == instance.id }?.settings ?? [:]
        return (descriptor?.fields ?? []).contains { field in
            MacPath.normalized(settings[field.key] ?? field.value, field: field, remote: remote)
                != MacPath.normalized(savedSettings[field.key] ?? field.value, field: field, remote: remote)
        }
    }

    func submission() -> RuntimeInstance? {
        guard problem == nil, let descriptor, let typeID else { return nil }
        var values = settings
        for field in descriptor.fields {
            values[field.key] = MacPath.normalized(settings[field.key] ?? field.value, field: field, remote: remote)
        }
        return RuntimeInstance(enabled: enabled, id: instance?.id ?? draftID,
            name: name.trimmingCharacters(in: .whitespacesAndNewlines), typeId: typeID,
            gatewayId: instance?.gatewayId ?? store.gateway.id, settings: values)
    }
}

extension RuntimeTypeDescriptor {
    var supportsAutomaticNaming: Bool { fields.contains { $0.key == "automaticNaming" } }
}

private enum MacPath {
    static func expanded(_ value: String) -> String {
        NSString(string: value.trimmingCharacters(in: .whitespacesAndNewlines)).expandingTildeInPath
    }

    /// A remote path is the other machine's: kept as typed, with no `~` expansion.
    static func normalized(_ value: String, field: SettingField, remote: Bool = false) -> String {
        // Executable discovery stores a mode in the path slot. Never resolve it relative to the app.
        if field.executableDiscovery != nil && value == "search" { return value }
        guard !remote, field.kind == .filePath || field.kind == .directoryPath else {
            return value.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let path = expanded(value)
        guard !path.isEmpty else { return "" }
        return URL(fileURLWithPath: path).standardizedFileURL.path
    }

    static func isValid(_ value: String, field: SettingField, remote: Bool = false) -> Bool {
        guard field.kind == .filePath || field.kind == .directoryPath else { return true }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return !field.required }
        if remote { return trimmed.hasPrefix("/") && !trimmed.contains("\0") }
        let path = expanded(trimmed)
        return path.hasPrefix("/") && !path.contains("\0")
    }
}
