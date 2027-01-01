import AppKit
import Combine
import VeluneBindings

@MainActor final class MCPGatewaySetupController: SettingsSheetController {
    private typealias CheckRow = MCPGatewayChecks.CheckRow

    private let hub: DeviceHub
    private let onCreateSetupSession: (String) -> Void
    private var watches: Set<AnyCancellable> = []
    private let gatewayForm = SettingsFormView()
    private let registration = MCPGatewayRegistration()
    private let revisionForm = SettingsFormView()
    private let relayForm = SettingsFormView(grouped: true)
    private let missingNetwork = SettingsFormView()
    private let checkResults = SettingsFormView(grouped: true)
    private let heading = ToolUI.heading("")
    private let failureLabel = deviceError("")
    private let feedbackLabel = SettingsControls.label("", secondary: true)
    private let relayNote = SettingsControls.label("", secondary: true)
    private var gatewayID: String
    private var mcpAddress: String
    private var customAddress = ""
    private var savedConfiguration: MCPGatewayConfiguration?
    private var expectedRevision: UInt64?
    private var addRelayToConnection: Bool
    private var relayToken = ""
    private var failure: String?
    private var showsDevice = false
    private var saving = false
    private let networkFeedback = ReloadFeedback()
    private var results: [CheckRow] = []
    private var checkTask: Task<Void, Never>?
    private var checkContext: CheckContext?

    private struct CheckContext: Equatable {
        let relayURLs: [String]
        let deviceID: String?
    }

    private lazy var relayPicker = SettingsControls.popup(L10n.text("使用已有中继"), options: [], selected: -1) { [weak self] index in
        self?.pickRelay(index)
    }
    private lazy var relayPickerRow = SettingFieldRow(title: L10n.text("使用已有中继"), control: relayPicker)
    private lazy var addressField = SettingsControls.field(L10n.text("MCP 地址"), value: mcpAddress, prompt: "https://relay.example.com/mcp") { [weak self] value in
        self?.changeAddress(value)
    }
    private lazy var gatewayField = SettingsControls.field(L10n.text("网关公钥"), value: gatewayID, prompt: L10n.text("64 位十六进制公钥")) { [weak self] value in
        self?.gatewayID = value
        self?.inputsChanged()
    }
    private lazy var pasteButton = SettingsControls.button(L10n.text("粘贴配置摘要")) { [weak self] in self?.pasteSummary() }
    private lazy var addRelay = SettingsControls.toggle(L10n.text("同时添加到连接中继"), value: addRelayToConnection) { [weak self] value in
        self?.addRelayToConnection = value
        self?.inputsChanged()
    }
    private lazy var tokenField = SettingsControls.field(L10n.text("中继访问令牌（可选）"), value: relayToken, prompt: L10n.text("粘贴访问令牌"), secure: true) { [weak self] value in
        self?.relayToken = value
        self?.inputsChanged()
    }
    private lazy var tokenRow = SettingFieldRow(title: L10n.text("中继访问令牌（可选）"), control: tokenField)
    private lazy var retryNetwork = SettingsControls.button(L10n.text("重试")) { [weak self] in self?.loadNetwork(manual: true) }
    private lazy var checkButton = SettingsControls.button(L10n.text("检查连接")) { [weak self] in self?.checkConnection() }
    private lazy var editButton = SettingsControls.button(L10n.text("上一步")) { [weak self] in self?.previous() }
    private lazy var nextButton = SettingsControls.button(L10n.text("继续")) { [weak self] in self?.advance() }
    private lazy var saveButton = SettingsControls.button(L10n.text("保存")) { [weak self] in self?.save() }
    private lazy var cancelButton = SettingsControls.button(L10n.text("取消")) { [weak self] in self?.dismiss?() }
    private lazy var reloadButton = SettingsControls.button(L10n.text("载入当前设置")) { [weak self] in self?.loadCurrentGateway() }

    private var sharing: MCPSessionSharing { hub.mcpSessionSharing }
    private var network: RemoteNetworkSettingsModel { hub.networkSettings }
    private var savedRelayURLs: [String] {
        (network.network?.saved?.relay.urls ?? []).compactMap { MCPRelaySetupAddress.relayURL($0) }.map(\.absoluteString)
    }
    private var mcpURL: URL? { (try? normalizeMcpGatewayUrl(value: mcpAddress)).flatMap { URL(string: $0) } }
    private var relayOrigin: String? { mcpURL.flatMap(MCPRelaySetupAddress.relayOrigin)?.absoluteString }
    private var relayExists: Bool { relayOrigin.map(savedRelayURLs.contains) ?? false }
    private var deviceID: String? { hub.state?.deviceId }
    private var needsRelay: Bool { addRelayToConnection && !relayExists }
    private var busy: Bool { sharing.busy || saving }
    private var endpoint: @Sendable () throws -> VeluneRemoteEndpoint { { [hub] in try hub.remoteEndpoint() } }

    init(hub: DeviceHub, dismiss: @escaping () -> Void, onCreateSetupSession: @escaping (String) -> Void) {
        self.hub = hub
        self.onCreateSetupSession = onCreateSetupSession
        let sharing = hub.mcpSessionSharing
        gatewayID = sharing.configuration?.gatewayID ?? ""
        mcpAddress = sharing.configuration?.mcpURL.absoluteString ?? ""
        savedConfiguration = sharing.configuration
        expectedRevision = sharing.revision
        addRelayToConnection = sharing.configuration == nil
        super.init(grouped: false)
        self.dismiss = dismiss
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        heading.setAccessibilityRole(.init(rawValue: "AXHeading"))
        form.add(heading)
        revisionForm.row(L10n.text("MCP 网关已更新"), reloadButton)
        form.add(revisionForm)
        buildGatewayFields()
        form.add(gatewayForm)
        form.add(registration.form)
        form.add(failureLabel)
        actions(leading: [editButton], trailing: [cancelButton, nextButton, saveButton])
        let publishers = [hub.objectWillChange, sharing.objectWillChange, network.objectWillChange]
        Publishers.MergeMany(publishers).receive(on: RunLoop.main).sink { [weak self] _ in
            self?.stateChanged()
        }.store(in: &watches)
        retryNetwork.observeFeedback(networkFeedback)
        networkFeedback.$phase.receive(on: RunLoop.main).sink { [weak self] _ in
            self?.updateGatewayFields()
        }.store(in: &watches)
        stateChanged()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        if network.network == nil { loadNetwork() }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        checkTask?.cancel()
        checkTask = nil
    }

    private func buildGatewayFields() {
        let fields = SettingsFormView(grouped: true)
        gatewayForm.add(fields)
        relayPicker.setAccessibilityIdentifier("mcp.setup.relayPicker")
        fields.add(relayPickerRow)
        addressField.setAccessibilityIdentifier("mcp.setup.address")
        fields.row(L10n.text("MCP 地址"), addressField)
        gatewayField.font = .monospacedSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        gatewayField.lineBreakMode = .byTruncatingMiddle
        gatewayField.setAccessibilityIdentifier("mcp.setup.gateway")
        fields.row(L10n.text("网关公钥"), gatewayField)
        pasteButton.setAccessibilityIdentifier("mcp.setup.pasteSummary")
        fields.row(L10n.text("配置摘要"), pasteButton)
        feedbackLabel.isHidden = true
        fields.add(feedbackLabel)
        relayForm.section(L10n.text("连接中继"))
        relayForm.add(relayNote)
        addRelay.setAccessibilityIdentifier("mcp.setup.addRelay")
        relayForm.add(addRelay)
        tokenField.setAccessibilityIdentifier("mcp.setup.relayToken")
        relayForm.add(tokenRow)
        gatewayForm.add(relayForm)
        gatewayForm.add(missingNetwork)
        checkButton.setAccessibilityIdentifier("mcp.setup.checkConnection")
        gatewayForm.section(L10n.text("连接检查"), trailing: checkButton)
        checkResults.setAccessibilityIdentifier("mcp.setup.checkResults")
        gatewayForm.add(checkResults)
    }

    private func stateChanged() {
        if expectedRevision != sharing.revision, !saving,
           gatewayID == (savedConfiguration?.gatewayID ?? ""),
           mcpAddress == (savedConfiguration?.mcpURL.absoluteString ?? "") {
            loadCurrentGateway()
        }
        let context = CheckContext(relayURLs: savedRelayURLs, deviceID: deviceID)
        if checkContext != context {
            checkContext = context
            resetCheck()
        }
        update()
    }

    private func update() {
        heading.stringValue = showsDevice ? L10n.text("登记这台 Mac") : sharing.configuration == nil ? L10n.text("配置 MCP 网关") : L10n.text("编辑 MCP 网关")
        revisionForm.isHidden = expectedRevision == sharing.revision
        gatewayForm.isHidden = showsDevice
        registration.form.isHidden = !showsDevice
        if showsDevice { updateDeviceFields() }
        else { updateGatewayFields() }
        failureLabel.stringValue = failure ?? ""
        failureLabel.isHidden = failure == nil
        editButton.isHidden = !showsDevice
        saveButton.isHidden = !showsDevice
        nextButton.isHidden = showsDevice
        let metadataFailed = results.last?.status == .failed
        nextButton.title = metadataFailed ? L10n.text("仍要继续") : L10n.text("继续")
        nextButton.keyEquivalent = metadataFailed || showsDevice ? "" : "\r"
        nextButton.isEnabled = !busy && checkTask == nil
        editButton.isEnabled = !busy
        cancelButton.isEnabled = !busy
        cancelButton.keyEquivalent = "\u{1b}"
        saveButton.title = sharing.enabled ? L10n.text("保存") : L10n.text("保存并开启")
        saveButton.keyEquivalent = showsDevice ? "\r" : ""
        saveButton.showFeedback(saving ? .reading : .idle)
        saveButton.isEnabled = !busy && deviceID != nil && expectedRevision != nil && expectedRevision == sharing.revision
            && !(needsRelay && network.busy)
    }

    private func updateGatewayFields() {
        gatewayField.toolTip = MCPRelaySetupAddress.gatewayKey(gatewayID)
        let options = [L10n.text("自定义地址")] + savedRelayURLs
        if relayPicker.itemTitles != options {
            relayPicker.removeAllItems()
            relayPicker.addItems(withTitles: options)
        }
        relayPickerRow.isHidden = options.count == 1
        let selected = relayOrigin.flatMap { savedRelayURLs.firstIndex(of: $0) }.map { $0 + 1 } ?? 0
        relayPicker.selectItem(at: selected)
        relayForm.isHidden = relayOrigin == nil
        addRelay.isHidden = relayExists
        tokenRow.isHidden = !needsRelay
        addRelay.state = addRelayToConnection ? .on : .off
        if let relayOrigin {
            let configured = network.network?.saved?.credentials.contains {
                RemoteNetworkSettingsModel.urlKey($0.url) == relayOrigin && $0.configured
            } ?? false
            relayNote.stringValue = relayExists
                ? L10n.text("{0} 已在连接中继中启用。{1}", relayOrigin, configured ? L10n.text("已配置访问令牌。") : L10n.text("未配置访问令牌。"))
                : relayOrigin
        }
        let networkFailure = network.network?.saved == nil ? network.failure : nil
        if let networkFailure {
            let current = missingNetwork.arrangedSubviews.first as? NSTextField
            if current?.stringValue != networkFailure {
                missingNetwork.clear()
                missingNetwork.add(deviceError(networkFailure))
                missingNetwork.add(retryNetwork)
            }
        }
        if networkFailure == nil, networkFeedback.phase != .idle,
           missingNetwork.arrangedSubviews.first !== retryNetwork {
            missingNetwork.clear()
            missingNetwork.add(retryNetwork)
        }
        missingNetwork.isHidden = networkFailure == nil && networkFeedback.phase == .idle
        retryNetwork.isEnabled = !network.busy && !busy
        let controls: [NSControl] = [addressField, gatewayField, tokenField, pasteButton, addRelay, relayPicker, reloadButton]
        for control in controls {
            control.isEnabled = !busy
        }
        checkButton.title = results.isEmpty ? L10n.text("检查连接") : L10n.text("重新检查")
        checkButton.isEnabled = !busy && checkTask == nil
    }

    private func updateDeviceFields() {
        let name = hub.state?.descriptor?.name ?? DeviceHub.deviceName
        let replaces = gatewayID.lowercased() != sharing.configuration?.gatewayID
            && (sharing.activeTarget != nil || sharing.deviceControlEnabled || sharing.deviceConfigurationEnabled)
        registration.render(.init(name: name, id: deviceID, failure: hub.failure, replacesAuthorization: replaces, busy: busy)) { [weak self] in
            guard let self, !busy, let prompt = hub.mcpRelaySetupPrompt() else { return }
            onCreateSetupSession(prompt)
        }
    }

    private func pickRelay(_ index: Int) {
        let urls = savedRelayURLs
        guard index >= 0 && index <= urls.count else { return }
        if index == 0 {
            setAddress(customAddress)
        } else {
            if !relayExists { customAddress = mcpAddress }
            setAddress(urls[index - 1] + "mcp")
        }
        feedbackLabel.isHidden = true
    }

    private func changeAddress(_ value: String) {
        let origin = relayOrigin
        mcpAddress = value
        if origin != relayOrigin {
            relayToken = ""
            tokenField.stringValue = ""
        }
        inputsChanged()
    }

    private func setAddress(_ value: String) {
        addressField.stringValue = value
        changeAddress(value)
    }

    private func loadCurrentGateway() {
        savedConfiguration = sharing.configuration
        expectedRevision = sharing.revision
        gatewayID = savedConfiguration?.gatewayID ?? ""
        gatewayField.stringValue = gatewayID
        addRelayToConnection = savedConfiguration == nil
        showsDevice = false
        feedbackLabel.isHidden = true
        setAddress(savedConfiguration?.mcpURL.absoluteString ?? "")
    }

    private func inputsChanged() {
        resetCheck()
        update()
    }

    private func loadNetwork(manual: Bool = false) {
        guard !network.busy, networkFeedback.phase != .reading else { return }
        if manual { networkFeedback.begin() }
        Task { [weak self, network, endpoint] in
            await network.load(endpoint)
            if manual { self?.networkFeedback.finish(succeeded: network.failure == nil) }
        }
    }

    private func previous() {
        failure = nil
        showsDevice = false
        update()
    }

    private func pasteSummary() {
        let summary = MCPRelaySetupSummary.parse(NSPasteboard.general.string(forType: .string) ?? "")
        var filled: [String] = []
        if let url = summary.mcpURL ?? summary.relayURL?.appending(path: "mcp") {
            setAddress(url.absoluteString)
            filled.append(L10n.text("MCP 地址"))
        }
        if let key = summary.gatewayPublicKey {
            gatewayID = key
            gatewayField.stringValue = key
            filled.append(L10n.text("网关公钥"))
        }
        var feedback = filled.isEmpty ? L10n.text("未识别到有效的地址或网关公钥。") : L10n.text("已回填：{value}", filled.joined(separator: L10n.text("、")))
        if let mcp = summary.mcpURL, let relay = summary.relayURL, MCPRelaySetupAddress.relayOrigin(for: mcp) != relay {
            feedback = L10n.text("中继与 MCP 地址不同源。连接中继按 MCP 地址填写。")
        }
        feedbackLabel.stringValue = feedback
        feedbackLabel.isHidden = false
        inputsChanged()
    }

    private func inputFailure() -> String? {
        guard mcpURL != nil, let key = MCPRelaySetupAddress.gatewayKey(gatewayID) else {
            return L10n.text("输入带路径的 HTTPS 地址与 64 位十六进制网关公钥。")
        }
        if key == deviceID { return L10n.text("请填写服务端网关公钥；当前填写的是这台 Mac 的设备 ID。") }
        if needsRelay, let relayOrigin, !relayToken.isEmpty,
           !RemoteNetworkSettingsModel.validToken(relayToken, for: relayOrigin) {
            return L10n.text("中继访问令牌只可包含可见 ASCII 字符，最多 8192 字节。")
        }
        return nil
    }

    private func advance() {
        failure = inputFailure()
        if failure == nil { showsDevice = true }
        update()
    }

    private func save() {
        failure = inputFailure()
        guard failure == nil, deviceID != nil, let expectedRevision, expectedRevision == sharing.revision,
              let relayOrigin, let mcpURL,
              let configuration = MCPGatewayConfiguration(gatewayID: gatewayID, mcpAddress: mcpURL.absoluteString) else { update(); return }
        saving = true
        update()
        Task {
            defer { saving = false; update() }
            if needsRelay {
                if network.network?.saved == nil { await network.load(endpoint) }
                guard network.network?.saved != nil else {
                    failure = network.failure ?? L10n.text("读取连接设置后才能添加中继。请稍后重试。")
                    return
                }
                if !relayExists {
                    await network.addRelay(relayOrigin, token: relayToken, endpoint: endpoint)
                    if let relayFailure = network.failure {
                        failure = relayFailure
                        return
                    }
                    guard relayExists else {
                        failure = L10n.text("中继尚未加入连接设置，请重试。")
                        return
                    }
                }
            }
            do {
                try await sharing.configure(configuration, expectedRevision: expectedRevision)
                dismiss?()
            } catch {
                failure = L10n.diagnostic(error.localizedDescription)
            }
        }
    }

    private func resetCheck() {
        checkTask?.cancel()
        checkTask = nil
        results = []
        failure = nil
        renderChecks()
    }

    private func checkConnection() {
        failure = nil
        let inputIssue = inputFailure()
        let relayDetail: String
        if relayOrigin == nil { relayDetail = L10n.text("填写 MCP 地址后确定中继。") }
        else if relayExists { relayDetail = L10n.text("已存在于连接中继") }
        else { relayDetail = addRelayToConnection ? L10n.text("将随保存一并添加") : L10n.text("未添加中继") }
        let inputRow = CheckRow(title: L10n.text("输入格式"), detail: inputIssue ?? L10n.text("HTTPS 地址和网关公钥格式有效"), status: inputIssue == nil ? .passed : .failed)
        let relayRow = CheckRow(title: L10n.text("中继配置"), detail: relayDetail, status: relayExists ? .passed : .info)
        let metadataTitle = L10n.text("MCP 元数据端点")
        guard let mcpURL, let relayOrigin, let origin = URL(string: relayOrigin) else {
            results = [inputRow, relayRow, CheckRow(title: metadataTitle, detail: L10n.text("请填写有效的 MCP 地址。"), status: .skipped)]
            renderChecks()
            update()
            return
        }
        results = [inputRow, relayRow, CheckRow(title: metadataTitle, detail: L10n.text("正在读取 OAuth 资源元数据"), status: .pending)]
        checkTask = Task { [weak self] in
            let metadata = await MCPGatewayChecks.checkMetadata(mcpURL: mcpURL, origin: origin)
            guard !Task.isCancelled, let self else { return }
            results = [inputRow, relayRow, CheckRow(title: metadataTitle, detail: metadata ?? L10n.text("资源地址与输入一致"), status: metadata == nil ? .passed : .failed)]
            checkTask = nil
            renderChecks()
            update()
        }
        renderChecks()
        update()
    }

    private func renderChecks() {
        checkResults.clear()
        checkResults.isHidden = results.isEmpty
        guard !results.isEmpty else { return }
        checkResults.add(MCPGatewayChecks.resultsView(results))
    }
}
