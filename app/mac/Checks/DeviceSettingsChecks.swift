#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func deviceSettingsChecks() -> Never {
    checkMCPRelaySetup()
    let output = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] ?? "/tmp/velune-device-settings", isDirectory: true)
    try! FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
    let locator = DeviceLocator(relayUrls: ["https://relay.example.com"], directAddresses: [], lookupUrls: [])
    let contacts = [
        DeviceContact(peerId: "synthetic-ipad", name: "Test iPad", locator: locator, confirmation: .confirmed(attemptId: "pair-ipad"),
                      paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "synthetic-android", name: "Android Phone", locator: locator, confirmation: .confirmed(attemptId: "pair-android"),
                      paused: true, locatorSource: .authenticatedPeer, hostsSessions: true),
    ]
    let members = [
        DeviceMember(peerId: "synthetic-ipad", name: "Test iPad", canExecute: true),
        DeviceMember(peerId: "synthetic-android", name: "Android Phone", canExecute: true),
    ]
    let items = DeviceSettingsProjection.items(
        contacts: contacts, members: members, localName: "工作室 Mac", controlIngress: true,
        status: { $0 == "synthetic-ipad" ? "已连接" : "已停用" }, requestSummary: { _ in nil }
    )
    precondition(items.count == 2, "同一身份的联系人和可信成员必须只显示一次")
    precondition(items[0].trusted && items[0].canForget && items[0].enabled == true)
    precondition(items[1].enabled == false && !items[1].canOpen)

    func capture(_ controller: NSViewController, name: String, width: CGFloat, height: CGFloat,
                 appearance: NSAppearance.Name = .aqua) {
        let frame = NSRect(x: 0, y: 0, width: width, height: height)
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.appearance = NSAppearance(named: appearance)
        window.contentViewController = controller
        window.setContentSize(frame.size)
        let native = controller.view
        if let scroll = native as? NSScrollView {
            scroll.drawsBackground = true
            scroll.backgroundColor = .windowBackgroundColor
        }
        native.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        native.layoutSubtreeIfNeeded()
        precondition(native.bounds.size == frame.size, "\(name) 预期截图尺寸 \(frame.size)，实际 \(native.bounds.size)")
        guard let bitmap = native.bitmapImageRepForCachingDisplay(in: native.bounds) else {
            preconditionFailure("无法渲染 \(name)（\(native.bounds.size)）")
        }
        native.effectiveAppearance.performAsCurrentDrawingAppearance {
            native.cacheDisplay(in: native.bounds, to: bitmap)
        }
        precondition(bitmap.colorAt(x: 8, y: bitmap.pixelsHigh / 2)?.alphaComponent == 1,
                     "\(name) 缺少不透明的窗口底色")
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
            preconditionFailure("无法将 \(name) 编码为 PNG")
        }
        try! png.write(to: output.appendingPathComponent(name + ".png"), options: .atomic)
        precondition(!window.isVisible && !window.isKeyWindow)
        window.contentViewController = nil
    }

    let networkModel = RemoteNetworkSettingsModel()
    let savedNetwork = NetworkSettingsSummary(
        revision: 1, relay: RelayConfig(builtIn: true, urls: ["https://relay.example.com/"]), discovery: .developmentPublic,
        localDiscovery: true, pathPolicy: .automatic, bindAddresses: [], requestTimeoutMs: 10_000,
        credentials: [RelayCredentialSummary(url: "https://relay.example.com", configured: true)], withdrawnLookupUrls: []
    )
    let sampleNetwork = NetworkState(
        saved: savedNetwork, phase: .applied, appliedRevision: 1, generation: 1, errorCode: nil,
        facilities: [FacilityStatus(kind: .homeRelay, url: "https://relay.example.com/", reachability: .reachable)],
        relayCandidates: [
            RelayCandidateStatus(url: "https://use1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://usw1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://euc1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://aps1-1.relay.n0.iroh.link/", source: .builtIn, enabled: true, credentialConfigured: false, reachability: .unknown),
            RelayCandidateStatus(url: "https://relay.example.com/", source: .added, enabled: true, credentialConfigured: true, reachability: .reachable),
        ]
    )
    networkModel.installForCheck(sampleNetwork)
    let previewHome = output.appendingPathComponent("preview")
    let previewHub = DeviceHub(local: Transport(stateDirectory: previewHome, resourcesDirectory: Bundle.main.resourceURL!))
    let hostname = "工作室 Mac"
    let descriptor = EndpointDescriptor(version: 1, endpointId: "synthetic-local", name: hostname, incarnation: "device-checks",
                                        relayUrls: [], directAddresses: [], lookupUrls: [])
    let gateway = McpGatewayState(config: nil, revision: 0, identityRevision: 0,
                                  authorization: McpGatewayAuthorization(sessionShare: false, sessionControl: false, deviceConfiguration: false))
    let snapshot = RemoteServiceSnapshot(
        version: 1, deviceId: "synthetic-local", controlIngress: true, portForwardIngress: false, portForwards: [], descriptor: descriptor,
        contacts: contacts, members: members,
        incomingPairings: [], outgoingPairings: [], pending: [], outbox: [
            OutboxItem(id: "message", peerId: "synthetic-android", conversationId: "docs", title: "更新文档", kind: .send,
                       phase: .waiting, preview: "先核对本周的改动，再更新说明。", detail: nil, attempts: 0,
                       maxAttempts: 4, canCancel: true, needsAttention: false),
            OutboxItem(id: "stop", peerId: "synthetic-android", conversationId: "docs", title: "更新文档", kind: .stop,
                       phase: .uncertain, preview: "", detail: nil, attempts: 4,
                       maxAttempts: 4, canCancel: false, needsAttention: true)
        ], controllers: [
            ControllerStatus(peerId: "synthetic-ipad", phase: .connected, selected: true, foreground: false, paused: false,
                             intentRevision: 1, connectionEpoch: 1, viaDeviceIds: [], errorCode: nil, errorDetail: nil)
        ], network: sampleNetwork, mcpGateway: gateway, resetNotice: nil
    )
    previewHub.installForCheck(snapshot)
    capture(OutboxController(hub: previewHub), name: "pending-actions", width: 560, height: 480)
    let overview = RemoteDevicesController(hub: previewHub)
    capture(overview, name: "device-settings-light", width: 690, height: 480)
    precondition(deviceButton("安装到 iPad…", in: overview.view) != nil, "设备总览缺少 iPad 安装入口")
    capture(RemoteDevicesController(hub: previewHub), name: "device-settings-dark", width: 690, height: 480, appearance: .darkAqua)
    capture(RemoteDevicesController(hub: previewHub), name: "device-settings-compact", width: 690, height: 360)
    verifyDeviceRows(overview.view, hub: previewHub)
    let portPage = PortForwardController(hub: previewHub)
    let portView: NSView = portPage.view
    let target = nativeCheckControl(portView, "ports.service", as: NSTextField.self)
    let port = nativeCheckControl(portView, "ports.listen", as: NSTextField.self)
    let selector = nativeCheckControl(portView, "ports.device", as: NSPopUpButton.self)
    let direction = nativeCheckControl(portView, "ports.direction", as: NSPopUpButton.self)
    let submit = nativeCheckControl(portView, "ports.start", as: NSButton.self)
    precondition(selector?.titleOfSelectedItem == "Test iPad" && selector?.itemTitles.contains("Android Phone") == false,
                 "自动选中唯一启用的配对设备，停用的联系人不能监听端口")
    let pageURL = "http://localhost:3000/html/demo?panel=one#document"
    nativeCheckEdit(target, value: pageURL)
    precondition(submit?.title == L10n.text("转发并打开") && submit?.isEnabled == true)
    nativeCheckEdit(port, value: "43000")
    var forwarding = snapshot
    forwarding.portForwardIngress = true
    forwarding.portForwards = [
        PortForward(id: "first", peerId: "synthetic-ipad", initiatedHere: true, listeningHere: true,
                    listenPort: 41000, targetPort: 41001, targetUnreachable: false, webUrl: "http://127.0.0.1:41000/"),
        PortForward(id: "second", peerId: "synthetic-ipad", initiatedHere: false, listeningHere: false,
                    listenPort: 42000, targetPort: 42001, targetUnreachable: false, webUrl: nil),
    ]
    previewHub.installForCheck(forwarding)
    let fromMessage = PortForwardController(hub: previewHub, peerID: "synthetic-ipad", page: pageURL, failure: L10n.text("连接失败"))
    let confirmation: NSView = fromMessage.view
    let request = nativeCheckControl(confirmation, "ports.service", as: NSTextField.self)
    let confirm = nativeCheckControl(confirmation, "ports.start", as: NSButton.self)
    precondition(request?.stringValue == pageURL && confirm?.title == L10n.text("转发并打开") && confirm?.isEnabled == true,
                 "自动转发失败后应保留链接所属设备和完整地址以便重试")
    let visible = nativeCheckViews(confirmation).filter { !$0.isHiddenOrHasHiddenAncestor }
    precondition(!visible.contains { ($0 as? NSButton)?.title == L10n.text("打开网页") || $0 is NSSwitch },
                 "重试失败的链接时不能误开上一次的文档或误开本机访问权限")
    capture(portPage, name: "device-ports", width: 616, height: 550)
    precondition(target?.stringValue == pageURL && port?.stringValue == "43000",
                 "对端开始转发时不能清空正在编辑的链接或端口")
    let rows = nativeCheckViews(portView).compactMap { $0 as? NSButton }.filter { !$0.isHiddenOrHasHiddenAncestor }
    precondition(rows.filter { $0.title == L10n.text("打开网页") }.count == 1,
                 "只在本机监听的规则上提供打开网页")
    precondition(rows.filter { $0.title == L10n.text("停止") }.count == 2, "本机和对端发起的转发均可停止")
    nativeCheckChoose(direction, title: L10n.text("反向（共享本机服务）"))
    precondition(submit?.title == L10n.text("开始转发") && target?.placeholderString == L10n.text("本机服务端口"))
    previewHub.installForCheck(snapshot)
    precondition(deviceButton("停止", in: portView) == nil, "转发结束后及时移除已失效的操作")
    let wireProblem = "对端 wire 29，本机 wire 30。请用同一 develop 构建两端。"
    var blocked = snapshot
    blocked.controllers[0].phase = .blocked
    blocked.controllers[0].errorCode = "application_wire_mismatch"
    blocked.controllers[0].errorDetail = wireProblem
    previewHub.installForCheck(blocked)
    precondition(previewHub.statusText(for: "synthetic-ipad") == L10n.diagnostic(wireProblem))
    var alternatives = snapshot
    alternatives.contacts = []
    alternatives.members = []
    alternatives.controllers = []
    alternatives.controlIngress = false
    previewHub.installForCheck(alternatives)
    capture(overview, name: "device-empty-light", width: 690, height: 480)
    precondition(nativeCheckViews(overview.view).compactMap { $0 as? NSSwitch }.map(\.state) == [.off])
    alternatives.contacts = contacts
    for index in alternatives.contacts.indices {
        alternatives.contacts[index].name = "Design Studio"
        alternatives.contacts[index].peerId = index == 0 ? "a1234abc-test" : "b5678def-test"
    }
    alternatives.contacts[1].confirmation = .pending(attemptId: "pair-2")
    alternatives.outgoingPairings = [
        PairingStatus(attemptId: "pair-2", peerId: alternatives.contacts[1].peerId,
                      name: "Design Studio", phase: .awaitingApproval, verificationCode: "12345678",
                      expiresAtUnixSeconds: UInt64(Date().timeIntervalSince1970) + 300)
    ]
    alternatives.members = [DeviceMember(peerId: "member-only", name: "MacBook Pro", canExecute: true)]
    previewHub.installForCheck(alternatives)
    capture(overview, name: "device-duplicates-light", width: 690, height: 480)
    let names = nativeCheckText(in: overview.view)
    for prefix in ["a1234abc", "b5678def"] {
        precondition(names.contains(L10n.text("{0}（{1}）", "Design Studio", prefix)))
    }
    precondition(names.contains(L10n.text("已信任，本机远程控制已关闭")))
    precondition(names.contains(L10n.text("等待对方允许，核对码 {value}", "1234 5678")))
    precondition(deviceButton("取消配对", in: overview.view) != nil)
    var trusted = snapshot
    trusted.contacts[0].hostsSessions = false
    trusted.members[0].canExecute = false
    trusted.controllers = []
    trusted.members.append(DeviceMember(peerId: "member-only", name: "Remote", canExecute: nil))
    previewHub.installForCheck(trusted)
    capture(overview, name: "device-access-light", width: 690, height: 480)
    let menusByPeer = nativeCheckViews(overview.view).compactMap { $0 as? NSPopUpButton }
    precondition(menusByPeer.count == 3)
    precondition(!menusByPeer[0].itemTitles.contains(L10n.text("打开")) && !menusByPeer[2].itemTitles.contains(L10n.text("打开")))
    precondition(menusByPeer.map { $0.menu?.item(withTitle: L10n.text("设备遥测…"))?.isEnabled } == [true, false, true])
    precondition(nativeCheckViews(overview.view).compactMap { $0 as? NSSwitch }.map(\.state) == [.on, .on, .off])
    checkRemoteTelemetry(trusted, home: previewHome.appendingPathComponent("telemetry-check")) { remote, name in
        capture(remote, name: "device-telemetry-\(name)", width: 600, height: 464)
    }
    trusted.members.removeFirst()
    previewHub.installForCheck(trusted)
    capture(overview, name: "device-revoked-light", width: 690, height: 480)
    precondition(nativeCheckText(in: overview.view).contains(L10n.text("信任已撤销")))
    precondition(nativeCheckViews(overview.view).compactMap { $0 as? NSPopUpButton }.first?.itemTitles.contains(L10n.text("设备遥测…")) == false)
    previewHub.installForCheck(snapshot)
    capture(IPadInstallationController(model: IPadInstallationModel(), dismiss: {}), name: "device-install-light", width: 600, height: 310)
    let pairing = DevicePairingController(hub: previewHub, dismiss: {})
    func capturePairing(_ name: String) {
        let size = DevicePairingController.panelSize(for: previewHub)
        capture(pairing, name: name, width: size.width, height: size.height)
    }
    capturePairing("device-pairing-light")
    precondition(deviceButton("安装到 iPad…", in: pairing.view) == nil)
    deviceButton("创建配对邀请", in: pairing.view)!.performClick(nil)
    precondition(deviceButton("生成配对二维码", in: pairing.view)?.isEnabled == true)
    capturePairing("device-pairing-allow-light")
    let invitation = BindingRemoteInvitation(encoded: String(repeating: "synthetic-qr-", count: 32),
                                             expiresAtUnixSeconds: UInt64(Date().timeIntervalSince1970) + 300, issuer: "synthetic-local")
    previewHub.installForCheck(snapshot, invitation: invitation)
    capturePairing("device-pairing-qr-light")
    precondition(deviceButton("复制邀请", in: pairing.view) != nil)
    nativeCheckClick(deviceButton("结束邀请", in: pairing.view))
    precondition(previewHub.invitation == nil)
    deviceButton("返回", in: pairing.view)!.performClick(nil)
    deviceButton("粘贴设备邀请", in: pairing.view)!.performClick(nil)
    precondition(deviceButton("连接", in: pairing.view)?.isEnabled == false)
    capturePairing("device-pairing-connect-light")
    let connection = RemoteNetworkSettingsController(model: networkModel, endpoint: { throw TransportError.unavailable }, dismiss: {})
    capture(connection, name: "device-connection-light", width: 620, height: 530)
    let builtIn = nativeCheckControl(connection.view, "remote.relay.built-in", as: DisclosureRow.self)!
    precondition(!builtIn.isAccessibilityExpanded(), "正常的内置中继默认只展示启用数量")
    builtIn.performClick(nil)
    capture(connection, name: "device-connection-relays", width: 620, height: 530)
    let menus = nativeCheckViews(connection.view).compactMap { $0 as? NSPopUpButton }
    precondition(menus.count == sampleNetwork.relayCandidates.count)
    checkTrailingColumn(menus, in: connection.view)
    precondition(menus.first?.itemTitles.contains(L10n.text("移除中继…")) == false && menus.last?.itemTitles.contains(L10n.text("移除中继…")) == true)
    nativeCheckClick(deviceButton("诊断与高级设置", in: connection.view))
    capture(connection, name: "device-connection-expanded-light", width: 620, height: 530)
    precondition(deviceButton("重新读取连接状态", in: connection.view) != nil)
    let relayEditor = RelayCredentialController(mode: .relay, existing: [], dismiss: {}, save: { _, _ in })
    capture(relayEditor, name: "device-relay-light", width: 530, height: 250)
    precondition(deviceButton("添加", in: relayEditor.view)?.isEnabled == false)
    let url = nativeCheckViews(relayEditor.view).compactMap { $0 as? ToolField }.first!
    precondition(!url.isBordered && !url.isBezeled)
    nativeCheckEdit(url, value: "https://example.org")
    precondition(deviceButton("添加", in: relayEditor.view)?.isEnabled == true)
    let replacement = RelayCredentialController(mode: .replace("https://example.org"), existing: [], dismiss: {}, save: { _, _ in })
    capture(replacement, name: "device-token-light", width: 530, height: 250)
    precondition(deviceButton("保存", in: replacement.view)?.isEnabled == false)
    let wizard = MCPGatewaySetupController(hub: previewHub, dismiss: {}, onCreateSetupSession: { _ in })
    let address = nativeCheckControl(wizard.view, "mcp.setup.address", as: NSTextField.self)!
    let gatewayField = nativeCheckControl(wizard.view, "mcp.setup.gateway", as: NSTextField.self)!
    nativeCheckEdit(address, value: "https://first.example.com/mcp")
    let token = nativeCheckControl(wizard.view, "mcp.setup.relayToken", as: NSSecureTextField.self)!
    nativeCheckEdit(token, value: "fixture-relay-key")
    nativeCheckEdit(address, value: "https://second.example.com/mcp")
    precondition(token.stringValue.isEmpty, "更换中继后必须清除原中继令牌")
    nativeCheckEdit(gatewayField, value: String(repeating: "ab", count: 32))
    capture(wizard, name: "device-mcp-gateway-light", width: 620, height: 560)
    deviceButton("继续", in: wizard.view)!.performClick(nil)
    precondition(address.isHiddenOrHasHiddenAncestor, "继续后应显示设备登记")
    capture(wizard, name: "device-mcp-registration-light", width: 620, height: 560)
    let snippet = nativeCheckControl(wizard.view, "mcp.setup.registration-details", as: DisclosureRow.self)!
    precondition(!snippet.isAccessibilityExpanded() && nativeCheckControl(wizard.view, "mcp.setup.copyDeviceTOML", as: NSButton.self) != nil)
    snippet.performClick(nil)
    capture(wizard, name: "device-mcp-registration-detail", width: 620, height: 560)
    precondition(nativeCheckViews(wizard.view).contains { ($0 as? NSTextField)?.stringValue.contains("device_id =") == true && !$0.isHiddenOrHasHiddenAncestor })
    deviceButton("上一步", in: wizard.view)!.performClick(nil)
    precondition(!address.isHiddenOrHasHiddenAncestor, "上一步应返回网关配置")
    precondition(address.stringValue == "https://second.example.com/mcp")
    precondition(gatewayField.stringValue == String(repeating: "ab", count: 32))
    let setup = ChatGPTMCPSetupController(mcpURL: URL(string: address.stringValue)!, dismiss: {})
    capture(setup, name: "device-chatgpt-setup-light", width: 560, height: 450)
    let instructions = nativeCheckViews(setup.view).compactMap { $0 as? NSTextField }.filter { !$0.isHiddenOrHasHiddenAncestor }
    precondition(instructions.contains { $0.stringValue == address.stringValue && $0.isSelectable }
                 && instructions.contains { $0.stringValue.contains("整机会话控制") },
                 "接入说明应保留可选取的网关全址，并说明操作所有会话需要的权限")

    // The preview has no endpoint. Consecutive failures must both restore the saved value.
    for _ in 0..<2 {
        let ingress = nativeCheckViews(overview.view).compactMap { $0 as? NSSwitch }.first!
        ingress.state = .off
        nativeCheckClick(ingress)
        waitFor("远程控制写入失败后开关应恢复") {
            nativeCheckViews(overview.view).compactMap { $0 as? NSSwitch }.first?.state == .on
        }
    }
    let suite = "local.velune.device-settings-check.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suite)!
    let legacyKey = String(repeating: "aa", count: 32)
    let replacementKey = String(repeating: "cd", count: 32)
    let enabledKey = "ChatGPTSessionShareEnabled"
    let controlKey = "MCPSessionControlEnabled"
    let configKey = "MCPDeviceConfigurationEnabled"
    defaults.set(legacyKey.uppercased(), forKey: "ChatGPTSessionShareGateway")
    defaults.set("https://gateway.example.com/mcp", forKey: "ChatGPTSessionShareMCPAddress")
    for key in [enabledKey, controlKey, configKey] { defaults.set(true, forKey: key) }

    let privateHome = output.appendingPathComponent("state-\(UUID().uuidString.prefix(8))", isDirectory: true)
    let directory = privateHome.appendingPathComponent("remote", isDirectory: true)
    try! FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    let transport = Transport(stateDirectory: privateHome, resourcesDirectory: Bundle.main.resourceURL!)
    let options = BindingRemoteOptions(
        identityFile: directory.appendingPathComponent("device-identity").path,
        stateFile: directory.appendingPathComponent("remote-state.json").path,
        deviceName: DeviceHub.deviceName,
        relay: RelayConfig(builtIn: false, urls: []), discovery: .none, pathPolicy: .automatic,
        bindAddresses: ["127.0.0.1:0"], requestTimeoutMs: 500
    )
    let endpoint = try! transport.openRemoteEndpoint(options)
    let before = try! endpoint.readMcpGateway()
    precondition(before.revision == 0 && before.config == nil)
    let hub = DeviceHub(local: transport, mcpDefaults: defaults)
    func waitFor(_ message: @autoclosure () -> String, _ ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(10)
        while !ready(), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        precondition(ready(), message())
    }
    hub.start()
    let sharing = hub.mcpSessionSharing
    waitFor("legacy MCP preferences were not restored: \(hub.failure ?? sharing.controlRestoreFailure ?? sharing.configurationRestoreFailure ?? "no reported error")") {
        sharing.revision == 1 && sharing.enabled && sharing.deviceControlEnabled && sharing.deviceConfigurationEnabled
    }
    let summaryPage = RemoteDevicesController(hub: hub)
    func sharingSummary() -> String? {
        nativeCheckControl(summaryPage.view, "devices.sharing", as: DeviceLink.self)?.accessibilityValue() as? String
    }
    precondition(sharingSummary()?.contains(L10n.text("MCP 已允许管理设备配置")) == true)
    let sharingPage = MCPSessionSharingSettingsController(hub: hub, dismiss: {}, onCreateSetupSession: { _ in })
    capture(sharingPage, name: "device-sharing-enabled-light", width: 650, height: 510)
    let switches = nativeCheckViews(sharingPage.view).compactMap { $0 as? NSSwitch }
    precondition(switches.count == 3 && switches.allSatisfy { $0.state == .on })
    checkTrailingColumn(switches, in: sharingPage.view)
    nativeCheckClick(deviceButton("网关与接入", in: sharingPage.view))
    capture(sharingPage, name: "device-sharing-expanded-light", width: 650, height: 510)
    precondition(deviceButton("创建配置会话", in: sharingPage.view) != nil)
    let migrated = try! endpoint.readMcpGateway()
    precondition(migrated.config?.gatewayId == legacyKey)
    precondition(migrated.config?.mcpUrl == "https://gateway.example.com/mcp")
    precondition(migrated.authorization.sessionControl && migrated.authorization.deviceConfiguration)
    let disk = try! JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: options.stateFile))) as! [String: Any]
    precondition((disk["mcp_gateway"] as? [String: String])?["gateway_id"] == legacyKey)
    precondition([enabledKey, controlKey, configKey].allSatisfy { defaults.bool(forKey: $0) })

    // A paired mobile device can receive a port even if it hosts no sessions.
    // Exercise both native controls and the live observer, with no visible window.
    do {
        let mobile = try VeluneRemoteEndpoint.open(options: BindingRemoteOptions(
            identityFile: directory.appendingPathComponent("test-phone-identity").path,
            stateFile: directory.appendingPathComponent("test-phone-state.json").path,
            deviceName: "Phone", relay: RelayConfig(builtIn: false, urls: []), discovery: .none,
            pathPolicy: .automatic, bindAddresses: ["127.0.0.1:0"], requestTimeoutMs: 5_000
        ), application: nil)
        defer { try? mobile.shutdown() }
        try mobile.setControlIngress(enabled: true)
        try mobile.setPortForwardIngress(enabled: true)
        let invitation = try mobile.createInvitation(lifetimeSeconds: 60)
        let intent = try endpoint.beginPairing(encoded: invitation.encoded)
        let incoming = try mobile.readState().incomingPairings.first { $0.attemptId == intent.attemptId }
        let localID = try endpoint.descriptor().endpointId
        precondition(incoming?.peerId == localID && incoming?.verificationCode != nil &&
                     incoming?.verificationCode == intent.verificationCode)
        _ = try mobile.approvePairing(attemptId: intent.attemptId, expectedPeerId: localID)
        let granted = try endpoint.pairingStatus(peerId: intent.peerId)
        precondition(granted.phase == .granted)
        let editor = PortForwardController(hub: hub, peerID: intent.peerId)
        let view: NSView = editor.view
        let service = nativeCheckControl(view, "ports.service", as: NSTextField.self)
        let start = nativeCheckControl(view, "ports.start", as: NSButton.self)
        let allow = nativeCheckControl(view, "ports.allow", as: NSSwitch.self)
        waitFor("无会话执行能力的已配对设备也可以作为端口转发目标") { service?.isEnabled == true }
        nativeCheckEdit(service, value: "39001")
        nativeCheckClick(start)
        waitFor("本机建立的正向转发未显示") { deviceButton("停止", in: view)?.isEnabled == true }
        let remote = try mobile.readState().portForwards
        precondition(remote.count == 1 && !remote[0].listeningHere && remote[0].targetPort == 39001)
        nativeCheckClick(deviceButton("停止", in: view))
        waitFor("停止后两端均应移除映射") {
            deviceButton("停止", in: view) == nil && allow?.isEnabled == true &&
                (try? mobile.readState().portForwards.isEmpty) == true
        }
        allow?.state = .on
        nativeCheckClick(allow)
        waitFor("本机授权未同步到管理页") { hub.state?.portForwardIngress == true && allow?.isEnabled == true }
        _ = try mobile.startPortForward(peerId: localID, direction: .reverse, target: "39002", listenPort: "")
        waitFor("对端发起反向转发时本机应出现网页入口") { deviceButton("打开网页", in: view) != nil }
        allow?.state = .off
        nativeCheckClick(allow)
        waitFor("取消接收后对方创建的监听端口应释放") {
            hub.state?.portForwardIngress == false && deviceButton("停止", in: view) == nil &&
                (try? mobile.readState().portForwards.isEmpty) == true
        }
        print("PASS Mac port forwarding: create, stop, receive reverse, revoke")
    } catch {
        preconditionFailure("Mac 端口转发验收失败，\(error)")
    }

    let network = hub.networkSettings
    let networkRevision = network.network!.saved!.revision
    let relay = "http://127.0.0.1:1/"
    let applied = try! endpoint.applyRelaySettings(
        expectedRevision: networkRevision,
        relay: RelayConfig(builtIn: false, urls: [relay]), credentials: []
    )
    waitFor("relay changes did not reach Mac settings with the Connection sheet closed") {
        network.network?.appliedRevision == applied.appliedRevision && network.network?.saved?.relay.urls == [relay]
    }

    let changed = try! endpoint.updateMcpGateway(
        config: McpGatewayConfig(mcpUrl: "https://relay.example.com/mcp", gatewayId: replacementKey),
        expectedRevision: migrated.revision
    )
    waitFor("the external gateway update did not reach Mac settings") { sharing.revision == changed.revision }
    precondition(sharing.configuration?.gatewayID == replacementKey)
    precondition(!sharing.enabled && !sharing.deviceControlEnabled && !sharing.deviceConfigurationEnabled && sharing.activeTarget == nil)
    precondition([enabledKey, controlKey, configKey].allSatisfy { !defaults.bool(forKey: $0) })
    let revoked = try! endpoint.mcpGatewayAuthorization(gatewayId: legacyKey)
    precondition(!revoked.sessionShare && !revoked.sessionControl && !revoked.deviceConfiguration)
    waitFor("网关更改后总览仍显示旧的授权") { sharingSummary() == L10n.text("未共享") }
    waitFor("关闭共享后应保留已展开的网关设置，移除多余授权开关") {
        nativeCheckViews(sharingPage.view).compactMap { $0 as? NSSwitch }.map(\.state) == [.off] &&
        deviceButton("创建配置会话", in: sharingPage.view) != nil
    }
    nativeCheckClick(deviceButton("网关与接入", in: sharingPage.view))
    capture(sharingPage, name: "device-sharing-light", width: 650, height: 510)

    let manual = MCPGatewayConfiguration(gatewayID: replacementKey, mcpAddress: "https://edited.example.com/mcp")!
    var savedManually = false
    Task {
        try! await sharing.configure(manual, expectedRevision: changed.revision)
        savedManually = true
    }
    waitFor("manual save did not enable MCP access") { savedManually }
    precondition(sharing.enabled && defaults.bool(forKey: enabledKey))
    precondition(try! endpoint.readMcpGateway().config?.mcpUrl == manual.mcpURL.absoluteString)

    let switched = try! endpoint.updateMcpGateway(
        config: McpGatewayConfig(mcpUrl: "https://gateway.example.com/mcp", gatewayId: legacyKey),
        expectedRevision: sharing.revision
    )
    let returned = try! endpoint.updateMcpGateway(config: manual.core, expectedRevision: switched.revision)
    waitFor("the gateway returned to its previous identity") { sharing.revision == returned.revision }
    precondition(sharing.configuration == manual && !sharing.enabled)

    let cleared = try! endpoint.updateMcpGateway(config: nil, expectedRevision: sharing.revision)
    waitFor("clearing Core did not clear the Mac gateway") { sharing.revision == cleared.revision }
    let afterClear = try! MCPSessionSharing.migrateLegacy(
        sharing.legacyConfiguration, from: endpoint.readState(), endpoint: endpoint
    )
    precondition(afterClear.mcpGateway.config == nil && afterClear.mcpGateway.revision == cleared.revision)
    precondition(!sharing.enabled && sharing.configuration == nil)
    defaults.removePersistentDomain(forName: suite)
    print("PASS MCP gateway: startup migration preserves all legacy permissions, Core revisions update Mac live, external changes revoke, manual save enables, clearing prevents reimport")
    print("PASS remote relay: Core updates Mac network settings with the Connection sheet closed")

    FileHandle.standardError.write(Data("PASS device settings: consistent device actions and overview, intent-first add, connect, share light/dark/compact captures\n".utf8))
    exit(0)
}

@MainActor private func checkTrailingColumn(_ controls: [NSView], in view: NSView) {
    let positions = controls.map { $0.convert($0.bounds, to: view).midX }
    precondition(positions.min()! > view.bounds.width * 0.8 && positions.max()! - positions.min()! < 1,
                 "同组操作应靠右对齐，实际横坐标 \(positions)")
}

@MainActor private func verifyDeviceRows(_ view: NSView, hub: DeviceHub) {
    let views = nativeCheckViews(view)
    let toggles = views.compactMap { $0 as? NSSwitch }
    precondition(toggles.map(\.state) == [.on, .on, .off])
    checkTrailingColumn(toggles, in: view)
    let menus = views.compactMap { $0 as? NSPopUpButton }
    precondition(menus.count == 2)
    checkTrailingColumn(menus, in: view)
    for (menu, enabled) in zip(menus, [true, false]) {
        menu.menu?.update()
        let open = menu.menu!.item(withTitle: L10n.text("打开"))!
        precondition(open.isEnabled == enabled && (enabled || open.toolTip != nil))
        precondition(menu.menu!.item(withTitle: L10n.text("端口转发…"))?.isEnabled == enabled,
                     "停用设备的端口转发入口必须同步停用")
        precondition(menu.itemTitles.contains(L10n.text("在本机撤销信任…")) && menu.itemTitles.contains(L10n.text("在本机移除此设备…")))
    }
    let links = views.compactMap { $0 as? DeviceLink }
    precondition(links.map(\.title) == ["Test iPad", L10n.text("连接设置"), L10n.text("待执行操作"), L10n.text("端口转发"), L10n.text("会话共享"), L10n.text("设备遥测")])
    let arrows = links.dropFirst().compactMap { ($0.subviews.first as? ListValueRow)?.arrangedSubviews.last }
    precondition(arrows.count == links.count - 1)
    checkTrailingColumn(arrows, in: view)
    for link in links {
        precondition(link.bounds.width > view.bounds.width * 0.7)
        for x in [2, link.bounds.midX, link.bounds.maxX - 2] {
            let point = link.convert(NSPoint(x: x, y: link.bounds.midY), to: link.superview)
            precondition(link.hitTest(point) === link, "整行应响应点击")
        }
    }
    var selected: WindowSeed?
    hub.openWorkspaceWindow = { selected = $0 }
    nativeCheckClick(links.first)
    hub.openWorkspaceWindow = nil
    guard let selected else { preconditionFailure("没有工作区时应请求开窗") }
    let workspace = ConversationWindowModel(application: .preview(), kind: .workspace, hub: hub)
    workspace.start(.open(selected))
    precondition(workspace.aggregated.filter == .peer("synthetic-ipad"),
                 "从设备设置打开首个工作区时，列表也应定位到选中的设备")
    workspace.noteWindowClosed()
}

@MainActor private func deviceButton(_ title: String, in view: NSView) -> NSButton? {
    nativeCheckButton(view, L10n.text(title))
}

@MainActor private func checkMCPRelaySetup() {
    let key = String(repeating: "ab", count: 32)
    let deviceID = String(repeating: "cd", count: 32)
    let relay = "https://relay.example.com/"
    let address = relay + "mcp"
    let summary = MCPRelaySetupSummary.parse("""
        relay_url = "\(relay)"
        mcp_url: \(address)
        gateway_public_key = "\(key.uppercased())"
        relay_token = "fixture-relay-secret"
        """)
    let bullets = MCPRelaySetupSummary.parse("""
        - 中继地址：\(relay)
        - **MCP 地址**：`\(address)`
        - 网关公钥：\(key)
        """)
    precondition(bullets == summary)
    precondition(summary.relayURL?.absoluteString == relay && summary.mcpURL?.absoluteString == address)
    precondition(summary.gatewayPublicKey == key)
    precondition(MCPRelaySetupSummary.parse("MCP 地址：https://relay.example.com/other").mcpURL == nil)
    precondition(MCPRelaySetupSummary.parse("网关公钥：fixture-oauth-secret").gatewayPublicKey == nil)

    let prompt = MCPRelaySetupPrompt.build(
        deviceName: "验收 Mac", deviceID: deviceID,
        existingRelayURLs: [relay, "https://name:fixture-relay-secret@relay.example.com/"],
        configuredMCPURL: URL(string: address + "?secret=fixture-oauth-secret"), configuredGatewayID: key
    )
    precondition(prompt.contains("device_id: \(deviceID)") && prompt.contains("device_name: 验收 Mac"))
    precondition(prompt.contains(key) && prompt.contains(relay) && prompt.contains("print-gateway-id"))
    for section in ["remote_relay", "mcp_gateway"] {
        precondition(prompt.contains("velune://devices/\(deviceID)/settings/\(section)"))
    }
    precondition(prompt.contains("velune_configure") && prompt.contains("token_file") && prompt.contains("oauth_metadata"))
    precondition(!prompt.contains("fixture-relay-secret") && !prompt.contains("fixture-oauth-secret"))
    let snippet = MCPRelaySetupPrompt.deviceRegistration(deviceName: "Élodie’s Mac mini", deviceID: deviceID)
    precondition(snippet == "[[devices]]\nalias = \"elodie-s-mac-mini\"\ndevice_id = \"\(deviceID)\"")

    let status = MCPSessionSharing.statusText
    precondition(status(false, false, false, false, nil) == L10n.text("尚未配置网关"))
    precondition(status(true, false, false, false, nil) == L10n.text("已配置，当前关闭"))
    precondition(status(true, true, true, true, "示例") == L10n.text("已开启，可控制所有会话并管理设备配置"))
    precondition(status(true, true, true, false, nil) == L10n.text("已开启，可控制本机所有会话"))
    precondition(status(true, true, false, true, nil) == L10n.text("已开启，可管理设备配置"))
    precondition(status(true, true, false, true, "示例") == L10n.text("已开启，可管理设备配置，{value}", L10n.text("正在共享“{value}”", "示例")))
    precondition(status(true, true, false, false, "示例") == L10n.text("正在共享“{value}”", "示例"))
    precondition(status(true, true, false, false, nil) == L10n.text("已开启"))

    let device = DeviceStore.preview()
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    workspace.start(.open(WindowSeed(conversationID: "sample-0")))
    let previous = workspace.focused
    let original = workspace.composer(for: previous)
    original.restoreSavedDraft(SavedComposerDraft(text: "已有草稿", attachments: []))
    let tab = workspace.openNewConversationTab(prefilledText: prompt)!
    let draft = workspace.composer(for: tab)
    precondition(workspace.focused === tab && tab.store.device === device)
    precondition(draft !== original && draft.text == prompt && original.text == "已有草稿")
    precondition(tab.store.transcript.rows.isEmpty && tab.store.acceptedSubmissions == 0)
    print("PASS MCP relay setup: summary formats, credential-free prompt, permission status, independent unsent Composer draft")
}
#endif
