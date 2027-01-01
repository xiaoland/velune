import AppKit
import Combine

@MainActor final class MCPSessionSharingSettingsController: SettingsSheetController {
    private enum Permission { case control, configuration }
    private let hub: DeviceHub
    private let onCreateSetupSession: (String) -> Void
    private var watches: Set<AnyCancellable> = []
    private var failure: String?
    private var updating = false
    private var gatewayExpanded = false
    private var applied: Presentation?

    private struct Presentation: Equatable {
        let enabled: Bool
        let busy: Bool
        let control: Bool
        let configurationAccess: Bool
        let configuration: MCPGatewayConfiguration?
        let controlFailure: String?
        let configurationFailure: String?
        let activeTitle: String?
        let hapiTitle: String?
        let hapiBusy: Bool
        let hapiFailure: String?
        let canCreate: Bool
        let failure: String?
    }

    private var sharing: MCPSessionSharing { hub.mcpSessionSharing }

    init(hub: DeviceHub, dismiss: @escaping () -> Void, onCreateSetupSession: @escaping (String) -> Void) {
        self.hub = hub
        self.onCreateSetupSession = onCreateSetupSession
        super.init(header: L10n.text("会话共享"))
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        let publishers = [hub.objectWillChange, sharing.objectWillChange, hub.hapiSharing.objectWillChange]
        Publishers.MergeMany(publishers).receive(on: RunLoop.main).sink { [weak self] _ in
            self?.render()
        }.store(in: &watches)
        render()
    }

    private func render() {
        let hapi = hub.hapiSharing
        let next = Presentation(enabled: sharing.enabled, busy: updating || sharing.busy, control: sharing.deviceControlEnabled,
                                configurationAccess: sharing.deviceConfigurationEnabled, configuration: sharing.configuration,
                                controlFailure: sharing.controlRestoreFailure, configurationFailure: sharing.configurationRestoreFailure,
                                activeTitle: sharing.activeTarget?.title, hapiTitle: hapi.pairing?.target.title,
                                hapiBusy: hapi.busy, hapiFailure: hapi.errorMessage, canCreate: hub.state != nil, failure: failure)
        guard applied != next else { return }
        applied = next
        form.clear()
        form.section("MCP")
        let enabled = SettingsSwitch(L10n.text("允许 MCP 访问本机"), value: next.enabled) { [weak self] value in
            guard let self else { return }
            if value && sharing.configuration == nil {
                rerender()
                showWizard()
            } else {
                run { try await $0.setEnabled(value) }
            }
        }
        enabled.isEnabled = !next.busy
        enabled.setAccessibilityIdentifier("mcp.sharing.enabled")
        form.add(ToolUI.row(DeviceRows.details(L10n.text("允许 MCP 访问本机"), sharing.statusText), NSView(), enabled))
        if next.enabled {
            addPermission(.control, title: L10n.text("整机会话控制"), description: L10n.text("允许浏览和操作现有及新建会话"),
                          value: next.control, identifier: "mcp.sharing.deviceControl")
            addPermission(.configuration, title: L10n.text("设备配置管理"), description: L10n.text("允许管理代理、提供商及界面设置"),
                          value: next.configurationAccess, identifier: "mcp.sharing.deviceConfiguration")
        }
        for message in [next.configurationFailure, next.controlFailure, next.failure].compactMap({ $0 }) {
            form.add(deviceError(message))
        }
        if let title = next.activeTitle {
            let revoke = SettingsControls.button(L10n.text("结束共享")) { [weak self] in self?.run { try await $0.revoke() } }
            revoke.isEnabled = !next.busy
            form.add(ToolUI.row(DeviceRows.details(L10n.text("正在共享"), title), NSView(), revoke))
        } else if next.enabled && !next.control {
            form.note(L10n.text("从会话菜单选择要共享的会话。"))
        }
        addGateway(next)
        addHapi(next)
    }

    private func rerender() {
        applied = nil
        render()
    }

    private func addPermission(_ permission: Permission, title: String, description: String, value: Bool, identifier: String) {
        let toggle = SettingsSwitch(title, value: value) { [weak self] enabled in
            guard let self else { return }
            if enabled {
                rerender()
                confirm(permission)
            } else {
                run {
                    switch permission {
                    case .control: try await $0.setDeviceControl(false)
                    case .configuration: try await $0.setDeviceConfiguration(false)
                    }
                }
            }
        }
        toggle.isEnabled = applied?.busy == false
        toggle.setAccessibilityIdentifier(identifier)
        form.add(ToolUI.row(DeviceRows.details(title, description), NSView(), toggle))
    }

    private func addGateway(_ next: Presentation) {
        let fields = SettingsFormView()
        if let config = next.configuration { addMCPAddress(config.mcpURL, form: fields) }
        let configure = SettingsControls.button(next.configuration == nil ? L10n.text("配置…") : L10n.text("编辑…")) { [weak self] in self?.showWizard() }
        configure.isEnabled = !next.busy
        configure.setAccessibilityIdentifier("mcp.sharing.setup")
        let summary = SettingsControls.label(gatewaySummary, secondary: true)
        fields.row(L10n.text("网关配置"), ToolUI.row(summary, NSView(), configure))

        let copy = SettingsControls.button(L10n.text("拷贝提示词")) { [hub] in
            if let prompt = hub.mcpRelaySetupPrompt() { copyMCPSetupText(prompt) }
        }
        let create = SettingsControls.button(L10n.text("创建配置会话")) { [weak self] in
            guard let self, let prompt = hub.mcpRelaySetupPrompt() else { return }
            onCreateSetupSession(prompt)
        }
        create.setAccessibilityIdentifier("mcp.sharing.createSetupSession")
        for button in [copy, create] {
            button.isEnabled = next.canCreate
            button.toolTip = next.canCreate ? nil : L10n.text("正在读取本机设备 ID")
        }
        fields.add(ToolUI.row(SettingsControls.label(L10n.text("部署自建中继与 MCP")), NSView(), copy, create))
        fields.note(L10n.text("Agent 部署后直接写入本机中继与 MCP 网关设置。"))

        let connect = SettingsControls.button(L10n.text("接入说明…")) { [weak self] in self?.showChatGPTSetup() }
        connect.isEnabled = next.configuration != nil && !next.busy
        connect.toolTip = next.configuration == nil ? L10n.text("请先配置 MCP 网关") : nil
        connect.setAccessibilityIdentifier("chatgpt.mcp.setup")
        fields.row(L10n.text("接入 ChatGPT"), connect)
        let section = form.disclosure(L10n.text("网关与接入"), content: fields, expanded: gatewayExpanded,
                                      summary: next.configuration?.mcpURL.host ?? L10n.text("尚未配置网关"))
        section.onChange = { [weak self] in self?.gatewayExpanded = $0 }
    }

    private func addHapi(_ next: Presentation) {
        form.section("HAPI")
        if let title = next.hapiTitle {
            let pairing = SettingsControls.button(L10n.text("查看配对二维码…")) { [weak self] in self?.showHapiPairing() }
            let stop = SettingsControls.button(L10n.text("结束共享"), action: hub.hapiSharing.stop)
            stop.isEnabled = !next.hapiBusy
            form.add(ToolUI.row(SettingsControls.label(title), NSView(), pairing, stop))
        } else {
            form.note(next.hapiBusy ? L10n.text("正在建立 HAPI 连接…") : L10n.text("从会话菜单选择“分享到 HAPI…”。"))
        }
        if let error = next.hapiFailure { form.add(deviceError(error)) }
    }

    private var gatewaySummary: String {
        guard let config = sharing.configuration else { return L10n.text("尚未配置网关") }
        return L10n.text("{0}，公钥前 8 位 {1}", config.mcpURL.host ?? "", config.gatewayID.prefix(8))
    }

    private func confirm(_ permission: Permission) {
        let title: String
        let detail: String
        let action: String
        switch permission {
        case .control:
            title = L10n.text("允许 MCP 控制本机所有会话？")
            detail = L10n.text("获准访问此网关的客户端可读取本机已有会话和历史消息，也可以新建、分叉、编辑和发送消息。")
            action = L10n.text("允许控制")
        case .configuration:
            title = L10n.text("允许 MCP 管理设备配置？")
            detail = L10n.text("获准访问此网关的客户端可以发现和安装已有代理、导入或修改提供商，以及更改设备设置。客户端只能看到凭据状态。")
            action = L10n.text("允许配置")
        }
        let revision = sharing.revision
        confirmDeviceAction(in: view.window, title: title, detail: gatewaySummary + "\n\n" + detail, action: action) { [weak self] in
            guard let self else { return }
            guard sharing.revision == revision else {
                failure = L10n.text("MCP 网关已更新，请核对当前配置后重新授权。")
                render()
                return
            }
            run {
                switch permission {
                case .control: try await $0.setDeviceControl(true)
                case .configuration: try await $0.setDeviceConfiguration(true)
                }
            }
        }
    }

    private func showWizard() {
        failure = nil
        render()
        SettingsControls.sheet(in: view.window, size: NSSize(width: 620, height: 560)) { [hub, onCreateSetupSession] dismiss in
            MCPGatewaySetupController(hub: hub, dismiss: dismiss) { prompt in
                dismiss()
                onCreateSetupSession(prompt)
            }
        }
    }

    private func showChatGPTSetup() {
        guard let url = sharing.configuration?.mcpURL else { return }
        SettingsControls.sheet(in: view.window, size: NSSize(width: 560, height: 450)) { dismiss in
            ChatGPTMCPSetupController(mcpURL: url, dismiss: dismiss)
        }
    }

    private func showHapiPairing() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 540, height: 500)) { [hub] dismiss in
            HapiShareSheetController(sharing: hub.hapiSharing, target: nil, dismiss: dismiss)
        }
    }

    private func run(_ operation: @escaping (MCPSessionSharing) async throws -> Void) {
        guard !sharing.busy && !updating else { return }
        failure = nil
        updating = true
        render()
        Task {
            defer { updating = false; render() }
            do { try await operation(sharing) }
            catch { failure = L10n.diagnostic(error.localizedDescription) }
        }
    }
}

@MainActor final class ChatGPTMCPSetupController: SettingsSheetController {
    private let mcpURL: URL

    init(mcpURL: URL, dismiss: @escaping () -> Void) {
        self.mcpURL = mcpURL
        super.init(header: L10n.text("将 Velune 接入 ChatGPT"))
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        let settings = link(L10n.text("打开 ChatGPT 连接器设置"), "https://chatgpt.com/#settings/Connectors")
        form.section(L10n.text("添加私用插件"), trailing: settings)
        addMCPAddress(mcpURL, form: form)
        form.note(L10n.text("添加自定义 MCP 服务器，粘贴地址。选择 OAuth，用网关允许的账户授权。"))
        form.note(L10n.text("如有预注册的客户端 ID 和密钥，按提示填写。"))
        let help = link(L10n.text("接入与账号限制"), "https://help.openai.com/en/articles/12584461-connecting-custom-mcp-servers-in-chatgpt")
        form.section(L10n.text("验证连接"), trailing: help)
        form.note(L10n.text("在 ChatGPT 对话中输入 @ 选择插件，请它列出 Velune 会话。"))
        form.note(L10n.text("如需操作本机所有会话，在「会话共享」中开启「整机会话控制」。"))
    }

    private func link(_ title: String, _ address: String) -> NSButton {
        SettingsControls.button(title) {
            if let url = URL(string: address) { NSWorkspace.shared.open(url) }
        }
    }
}

@MainActor private func addMCPAddress(_ url: URL, form: SettingsFormView) {
    let text = SettingsControls.label(url.absoluteString, secondary: true)
    text.isSelectable = true
    let copy = SettingsControls.button(L10n.text("拷贝")) { copyMCPSetupText(url.absoluteString) }
    copy.setAccessibilityLabel(L10n.text("拷贝 MCP 地址"))
    form.row(L10n.text("MCP 地址"), ToolUI.row(text, NSView(), copy))
}
func copyMCPSetupText(_ text: String) {
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
}

extension DeviceHub {
    func mcpRelaySetupPrompt() -> String? {
        guard let deviceID = state?.deviceId else { return nil }
        let configuration = mcpSessionSharing.configuration
        return MCPRelaySetupPrompt.build(
            deviceName: state?.descriptor?.name ?? Self.deviceName,
            deviceID: deviceID,
            existingRelayURLs: networkSettings.network?.saved?.relay.urls ?? [],
            configuredMCPURL: configuration?.mcpURL,
            configuredGatewayID: configuration?.gatewayID
        )
    }
}
