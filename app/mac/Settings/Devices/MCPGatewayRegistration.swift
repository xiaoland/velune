import AppKit

@MainActor final class MCPGatewayRegistration {
    struct Snapshot: Equatable {
        let name: String
        let id: String?
        let failure: String?
        let replacesAuthorization: Bool
        let busy: Bool
    }
    let form = SettingsFormView(grouped: true)
    private var applied: Snapshot?
    private var expanded = false

    func render(_ next: Snapshot, createSession: @escaping () -> Void) {
        guard next != applied else { return }
        applied = next
        form.clear()
        if let id = next.id {
            form.row(L10n.text("设备名称"), SettingsControls.label(next.name))
            let idText = SettingsControls.label(id, secondary: true)
            idText.isSelectable = true
            idText.maximumNumberOfLines = 1
            idText.lineBreakMode = .byTruncatingMiddle
            idText.toolTip = id
            let copyID = SettingsControls.button(L10n.text("拷贝")) { copyMCPSetupText(id) }
            copyID.setAccessibilityLabel(L10n.text("拷贝设备 ID"))
            form.row(L10n.text("设备 ID"), ToolUI.row(idText, NSView(), copyID))
            let snippet = MCPRelaySetupPrompt.deviceRegistration(deviceName: next.name, deviceID: id)
            let snippetLabel = SettingsControls.label(snippet)
            snippetLabel.isSelectable = true
            snippetLabel.font = .monospacedSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
            let copy = SettingsControls.button(L10n.text("拷贝片段")) { copyMCPSetupText(snippet) }
            copy.setAccessibilityIdentifier("mcp.setup.copyDeviceTOML")
            let fields = SettingsFormView()
            fields.add(snippetLabel)
            fields.note(L10n.text("将片段加入服务端 MCP 配置的设备清单。"))
            let details = form.disclosure(L10n.text("MCP 设备清单"), content: fields, expanded: expanded, trailing: copy)
            details.identify("mcp.setup.registration-details")
            details.onChange = { [weak self] in self?.expanded = $0 }
        } else if let message = next.failure {
            form.add(deviceError(message))
        } else {
            form.note(L10n.text("正在读取本机设备 ID…"))
        }
        let create = SettingsControls.button(L10n.text("创建 Agent 配置会话"), action: createSession)
        create.isEnabled = next.id != nil && !next.busy
        create.toolTip = next.id == nil ? L10n.text("正在读取本机设备 ID") : nil
        create.setAccessibilityIdentifier("mcp.setup.createSetupSession")
        form.row(L10n.text("还没部署服务端？"), create)
        if next.replacesAuthorization { form.note(L10n.text("保存新网关时会撤销旧网关的会话共享与设备授权。")) }
    }
}
