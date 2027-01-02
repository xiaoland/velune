#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func nativeCheckViews(_ root: NSView) -> [NSView] {
    [root] + root.subviews.flatMap(nativeCheckViews)
}

@MainActor func nativeCheckControl<T: NSControl>(_ root: NSView, _ id: String, as type: T.Type = T.self) -> T? {
    nativeCheckViews(root).compactMap { $0 as? T }.first {
        !$0.isHiddenOrHasHiddenAncestor && $0.accessibilityIdentifier() == id
    }
}

@MainActor func nativeCheckTableMenu(_ table: ToolTable, id: String, window: NSWindow) -> NSMenu? {
    guard let row = table.rows.firstIndex(where: { $0.id == id }) else { return nil }
    let rect = table.rect(ofRow: row)
    let location = table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
    let event = NSEvent.mouseEvent(with: .rightMouseDown, location: location, modifierFlags: [],
        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
        eventNumber: 1, clickCount: 1, pressure: 1)!
    return table.menu(for: event)
}

@MainActor func nativeCheckButton(_ root: NSView, _ title: String) -> NSButton? {
    nativeCheckViews(root).compactMap { $0 as? NSButton }.first {
        !$0.isHiddenOrHasHiddenAncestor && $0.title == title
    }
}

@MainActor func nativeCheckClick(_ control: NSControl?, file: StaticString = #fileID, line: UInt = #line) {
    let title = (control as? NSButton)?.title ?? control?.accessibilityLabel() ?? "未找到控件"
    guard let control, let action = control.action, control.isEnabled,
          NSApp.sendAction(action, to: control.target, from: control) else {
        preconditionFailure("无法操作原生控件「\(title)」", file: file, line: line)
    }
}

@MainActor func nativeCheckChoose(_ picker: NSPopUpButton?, title: String, file: StaticString = #fileID, line: UInt = #line) {
    guard let picker, let index = picker.itemTitles.firstIndex(of: title) else {
        let options = picker?.itemTitles.joined(separator: "、") ?? "未找到选择器"
        preconditionFailure("原生选择器缺少「\(title)」，当前选项：\(options)", file: file, line: line)
    }
    picker.selectItem(at: index)
    nativeCheckClick(picker, file: file, line: line)
}

@MainActor func nativeCheckEdit(_ field: NSTextField?, value: String, label: String? = nil,
                                file: StaticString = #fileID, line: UInt = #line) {
    let name = label ?? field?.accessibilityIdentifier() ?? field?.accessibilityLabel() ?? "未找到字段"
    guard let field, field.isEnabled, let delegate = field.delegate else {
        preconditionFailure("无法编辑原生文本字段「\(name)」", file: file, line: line)
    }
    field.stringValue = value
    delegate.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: field))
}

@MainActor func nativeCheckScrollableForm(_ controller: SettingsSheetController,
                                         file: StaticString = #fileID, line: UInt = #line) {
    let view = controller.view
    view.layoutSubtreeIfNeeded()
    guard let scroll = nativeCheckViews(view).compactMap({ $0 as? NSScrollView }).first,
          let document = scroll.documentView else {
        preconditionFailure("代理表单缺少滚动区域", file: file, line: line)
    }
    let visibleForm = controller.form.convert(controller.form.bounds, to: document).intersection(scroll.documentVisibleRect)
    precondition(scroll.frame.width == view.bounds.width && scroll.frame.height > view.bounds.height / 2 &&
                 visibleForm.width > 0 && visibleForm.height > 0,
                 "代理表单须占用页脚上方的可见区域，实际可见区域：\(visibleForm)", file: file, line: line)
}

@MainActor func nativeCheckText(in root: NSView) -> [String] {
    var visited = Set<ObjectIdentifier>()
    var text: [String] = []
    func visit(_ value: Any) {
        guard let object = value as? NSObject, visited.insert(ObjectIdentifier(object)).inserted else { return }
        if let element = value as? NSAccessibilityProtocol {
            text += [element.accessibilityLabel(), element.accessibilityTitle(), element.accessibilityValue() as? String].compactMap { $0 }
            for child in element.accessibilityChildren() ?? [] { visit(child) }
        }
        if let field = value as? NSTextField { text.append(field.stringValue) }
        if let view = value as? NSView {
            for child in view.subviews { visit(child) }
        }
    }
    visit(root)
    return text
}

@MainActor func runtimeEditorChecks(home: URL) -> Never {
    agentRuntimeEnvironmentChecks(home: home)
    func note(_ value: String) { FileHandle.standardError.write(Data((value + "\n").utf8)) }
    func wait(_ operation: String, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(15)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(condition(), "等待运行时编辑器检查超时：\(operation)")
    }
    let transport = Transport(stateDirectory: home.appendingPathComponent("runtime-editor"), resourcesDirectory: Bundle.main.resourceURL!)
    let gateway = try! transport.saveProvider(gatewayID: "default", provider: ProviderDraft(
        id: "synthetic-naming", name: "合成提供商", protocol: .chatCompletions, endpoint: "http://127.0.0.1:1/v1",
        executionBackend: .http, requestProfile: .native, authenticationSource: .apiKey, quotaSource: .none,
        models: [ProviderModel(recordKey: "", providerModelId: "synthetic-namer", nickname: "合成命名模型", contextWindow: 8192, maxOutputTokens: 4096)],
        quotaLimits: [], codexClientVersion: nil), authenticationEdit: .setApiKey(value: "synthetic"))
    let namingModel = gateway.gateways.flatMap(\.providers).first { $0.id == "synthetic-naming" }!.models[0].recordKey
    let source = RuntimeInstance(enabled: false, id: "synthetic-existing-runtime", name: "保留实例名称", typeId: .acp, gatewayId: "default", settings: ["binary": "/synthetic/source-agent", "source-only": "保留原类型字段"])
    let execution = RuntimeExecution(transport: .ssh(binary: "/usr/bin/ssh", destination: "synthetic.invalid", port: 2222), home: .managed(remoteRoot: "/synthetic/runtime-homes"), remoteResourcesDirectory: "/synthetic/resources")
    let launch = AcpLaunch(args: ["--synthetic", "source argument"], environment: ["SYNTHETIC_ONLY": "source value"])
    _ = try! transport.upsertRuntime(source, execution: execution, launch: launch)
    let devin = RuntimeInstance(enabled: false, id: "synthetic-devin", name: "合成 Devin", typeId: .devin,
        gatewayId: "default", settings: ["binary": "/synthetic/devin"])
    _ = try! transport.upsertRuntime(devin, execution: execution)
    let cage = AgentRuntime(id: "synthetic-cage", name: "合成 Cage 环境",
        spec: .claudeCage(binary: "/usr/bin/ssh", destination: "cage.invalid", port: nil,
                          managedHomeRoot: "/synthetic/cage-homes", remoteResourcesDirectory: "/synthetic/cage-resources",
                          cageBinary: nil, profileOrInstance: nil, allowHostLoopbackTunnel: false),
        environmentSettings: RuntimeEnvironmentSettings(proxy: nil, timezone: nil, locale: nil, computeProfile: nil),
        builtIn: false)
    let savedCage = try! transport.catalogOperation(.write, source: "runtimeEditorCheckSetup") {
        _ = try $0.upsertAgentRuntime(runtime: cage)
        return try $0.readAgentRuntime(runtimeId: cage.id).runtime
    }
    var cageDraft = AgentRuntimeDraft(runtime: savedCage)
    precondition(!cageDraft.allowHostLoopbackTunnel, "已保存的 SSH Cage 应保留关闭的宿主回环")
    cageDraft.name = "已编辑的 Cage"
    guard case .claudeCage(_, _, _, _, _, _, _, false) = try! cageDraft.runtime().spec else {
        preconditionFailure("编辑已保存的 SSH Cage 应继续提交关闭的宿主回环")
    }
    note("PASS runtime editor: editing a saved SSH Cage preserves disabled host loopback")
    let sandbox = AgentRuntime(id: "synthetic-sandbox", name: "合成 Sandbox",
        spec: .cloudflareSandbox(endpointUrl: ProcessInfo.processInfo.environment["VELUNE_CHECK_SANDBOX_ENDPOINT"]!,
                                 sandboxId: "native-check", managedHomeRoot: nil, remoteResourcesDirectory: nil),
        environmentSettings: RuntimeEnvironmentSettings(
            proxy: RuntimeProxySettings(httpProxy: nil, httpsProxy: nil, allProxy: nil, noProxy: "localhost"),
            timezone: "Asia/Seoul", locale: nil,
            computeProfile: RuntimeComputeProfile(instanceType: nil, cpuCores: 4, memoryMib: 8192, diskGib: nil)),
        builtIn: false)
    let sandboxReport = try! transport.catalogOperation(.write, source: "runtimeEditorCheckSetup") {
        _ = try $0.upsertAgentRuntime(runtime: sandbox)
        try $0.setAgentRuntimeCredential(runtimeId: sandbox.id, token: "synthetic-native-check")
        return try $0.probeAgentRuntime(runtimeId: sandbox.id)
    }
    try! transport.setRuntimeComposerChoices(RuntimeComposerChoices(runtimeId: source.id, runtimeType: source.typeId, lastChosen: TurnChoice(model: .native(providerId: "source-provider", modelId: "source-model"))))
    let device = DeviceStore(transport: transport)
    device.start()
    wait("读取实例和上次选择") {
        device.agentSummaries.contains { $0.id == source.id } && device.runtimeComposerChoices[source.id] != nil
    }
    func openEditor(_ instance: RuntimeInstance, page: RuntimeEditorController.Page = .program) -> (NSView, NSWindow, RuntimeEditorController) {
        wait("刷新运行时列表后打开编辑器") { !device.isLoading }
        let controller = RuntimeEditorController(store: device, instance: instance, page: page)
        precondition(RuntimeEditorController.sheetHeight <= 540)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 590, height: RuntimeEditorController.sheetHeight),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentViewController = controller
        controller.view.layoutSubtreeIfNeeded()
        wait("加载编辑器的运行环境") { controller.draft.executionReady }
        return (controller.view, window, controller)
    }
    let catalog = try! transport.executionCatalog()
    let connections = catalog.environments.filter { $0.kind == .ssh || $0.kind == .claudeCage }.map {
        EnvironmentPath(key: .init(peer: nil, runtime: $0.id), node: "测试节点", runtime: $0)
    }
    let labels = connections.map(NetworkEnvironment(paths: connections).routeLabel)
    precondition(labels.contains { $0.contains("SSH") } && labels.contains { $0.contains("Cage") },
                 "经本机接入的 SSH 和 Cage 不能被缩写成直接在本机运行")
    let (editor, window, form) = openEditor(source)
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.1)); editor.layoutSubtreeIfNeeded() }
    func popups(_ view: NSView) -> [NSPopUpButton] {
        (view as? NSPopUpButton).map { [$0] } ?? view.subviews.flatMap(popups)
    }
    settle()
    let sourceName = device.runtimeTypes.first { $0.id == .acp }!.name
    guard let picker = popups(editor).first(where: { $0.title == sourceName }) else { fatalError("原生类型选择器缺失") }
    precondition(picker.isEnabled, "现有实例的类型选择器必须可用")
    let originalSummary = catalog.agents.first { $0.id == source.id }!
    guard case .bound(let originalID, .managed) = originalSummary.runtimeBinding else { fatalError("旧 SSH 实例的 HOME 绑定缺失") }
    let originalBinding = HarnessRuntimeBinding.bound(runtimeId: originalID, home: .managed)
    precondition(form.draft.typeID == .acp && form.draft.binding == originalBinding && form.draft.launch == launch)
    precondition(form.draft.legacyExecution == nil)
    func capture(_ name: String, _ view: NSView) {
        guard let window = view.window else { preconditionFailure("无法定位 \(name)") }
        SettingsRedesignCheck.capture(window, to: home, as: name)
    }
    nativeCheckScrollableForm(form)
    capture("runtime-editor-top", editor)
    let add = RuntimeEditorController(store: device, instance: nil, startingType: .pi)
    let (newView, newWindow) = EnvironmentCheckUI.host(add, width: 550, height: 460)
    precondition(!newWindow.isVisible && add.draft.name == add.draft.descriptor?.name)
    for key in ["binary", "nodeBinary"] {
        let mode = nativeCheckControl(newView, "executable-mode-" + key, as: NSPopUpButton.self)
        nativeCheckChoose(mode, title: "跟随搜索")
    }
    capture("runtime-editor-add", newView)
    precondition(add.draft.submission() == nil &&
                 nativeCheckControl(newView, "agentDir", as: NSTextField.self) != nil &&
                 nativeCheckControl(newView, "sessionDir", as: NSTextField.self) != nil,
                 "添加向导应显示两个必填 Pi 目录并阻止保存")
    capture("runtime-editor-pi-directories", newView)
    let homePopup = popups(newView).first { $0.accessibilityLabel() == "HOME" }
    nativeCheckChoose(homePopup, title: "由 Velune 管理")
    let pending = add.draft.submission()
    precondition(pending?.settings["nodeBinary"] == "search" && pending?.settings["binary"] == "search",
                 "本机的跟随搜索是执行策略，不能保存为本地文件路径。\(add.draft.problem ?? "")")
    let enableNaming = nativeCheckControl(newView, "runtime-editor-automatic-naming", as: NSSwitch.self)!
    enableNaming.state = .on
    nativeCheckClick(enableNaming)
    precondition(add.draft.submission() == nil &&
                 popups(newView).contains { $0.accessibilityLabel() == "命名模型" },
                 "新代理缺少命名模型时应提示补全，不能误保存")
    let (launchView, launchWindow, _) = openEditor(source, page: .launch)
    precondition(nativeCheckButton(launchView, "添加参数") != nil && nativeCheckButton(launchView, "添加变量") != nil)
    capture("runtime-editor-launch", launchView)
    launchWindow.close()
    for (page, name) in [(RuntimeEditorController.Page.viewer, "viewer"), (.agentInfo, "agent-info"), (.account, "account")] {
        let (sheet, window, _) = openEditor(source, page: page)
        capture("runtime-editor-\(name)", sheet)
        window.close()
    }
    func chooseType(_ kind: RuntimeKind) {
        let popup = nativeCheckControl(editor, "runtime-editor-type", as: NSPopUpButton.self)
        nativeCheckChoose(popup, title: device.runtimeTypes.first { $0.id == kind }!.name)
    }
    func popup(_ label: String) -> NSPopUpButton? {
        popups(editor).first { !$0.isHiddenOrHasHiddenAncestor && $0.accessibilityLabel() == label }
    }
    nativeCheckEdit(nativeCheckControl(editor, "binary", as: NSTextField.self),
                    value: "/synthetic/edited-source-agent", label: "ACP 运行时入口")
    let originalChoice = NewConversationChoice.chosen(choice: TurnChoice(effort: "source-only-choice"))
    form.draft.restoreNewConversation(originalChoice)
    chooseType(.claudeCode)
    settle()
    capture("runtime-editor-claude", editor)
    precondition(form.draft.settings.isEmpty, "新类型使用独立字段")
    precondition(form.draft.newConversationSelection == .lastChosen && form.draft.launch == AcpLaunch(args: [], environment: [:]))
    let namingPrompt = "用用户的语言为会话取名。\n标题注明技术主题。"
    let targetSettings = ["binary": "/synthetic/target-agent", "agentDir": "/synthetic/target-state", "automaticNaming": "true",
                          "automaticNamingModel": namingModel]
    nativeCheckEdit(nativeCheckControl(editor, "binary", as: NSTextField.self),
                    value: targetSettings["binary"]!, label: "Claude 运行时入口")
    func binaryMode(_ title: String) {
        nativeCheckChoose(nativeCheckControl(editor, "executable-mode-binary", as: NSPopUpButton.self), title: title)
    }
    binaryMode("跟随搜索")
    precondition(form.draft.settings["binary"] == "search" &&
                 nativeCheckControl(editor, "binary", as: NSTextField.self) == nil)
    chooseType(.acp)
    precondition(form.draft.settings["binary"] == "/synthetic/edited-source-agent")
    chooseType(.claudeCode)
    binaryMode("固定路径")
    precondition(nativeCheckControl(editor, "binary", as: NSTextField.self)?.stringValue == targetSettings["binary"],
                 "临时跟随搜索后应恢复本类型尚未保存的路径")
    precondition(nativeCheckControl(editor, "agentDir", as: NSTextField.self) == nil,
                 "使用托管 HOME 时应隐藏代理目录")
    precondition(nativeCheckButton(editor, "HOME") == nil && popup("HOME") != nil, "HOME 应能直接选择")
    capture("runtime-editor-directories", editor)
    nativeCheckChoose(popup("HOME"), title: "继承当前用户")
    nativeCheckEdit(nativeCheckControl(editor, "agentDir", as: NSTextField.self),
                    value: targetSettings["agentDir"]!, label: "Claude 代理目录")
    nativeCheckChoose(popup("HOME"), title: "由 Velune 管理")
    precondition(form.draft.binding == originalBinding &&
                 nativeCheckControl(editor, "agentDir", as: NSTextField.self) == nil &&
                 form.draft.settings["agentDir"] == targetSettings["agentDir"],
                 "切回托管 HOME 应保留已编辑的代理目录草稿并隐藏字段")
    let namingToggle = nativeCheckControl(editor, "runtime-editor-automatic-naming", as: NSSwitch.self)!
    namingToggle.state = .on
    nativeCheckClick(namingToggle)
    precondition(popup("命名模型") != nil && form.draft.problem == nil, "停用的代理可以保留未完成的命名配置")
    nativeCheckChoose(popup("命名模型"), title: "合成命名模型（合成提供商）")
    let permission = device.runtimeTypes.first { $0.id == .claudeCode }!.permissionModes.first!
    let targetChoice = AgentPermissionDefault.fixed(mode: permission.id)
    settle()
    capture("runtime-editor-custom", editor)
    chooseType(.acp)
    settle()
    precondition(form.draft.settings["binary"] == "/synthetic/edited-source-agent" && form.draft.settings["source-only"] == "保留原类型字段")
    precondition(form.draft.newConversationSelection == originalChoice && form.draft.launch == launch)
    chooseType(.codex166)
    settle()
    precondition(form.draft.settings.isEmpty && form.draft.newConversationSelection == .lastChosen)
    chooseType(.claudeCode)
    settle()
    precondition(form.draft.settings == targetSettings && form.draft.newConversationSelection == .lastChosen && form.draft.binding == originalBinding)
    let targetName = device.runtimeTypes.first { $0.id == .claudeCode }!.name
    precondition(popups(editor).contains { $0.title == targetName && $0.isEnabled }, "原生选择器必须呈现当前类型")
    func scrollView(_ view: NSView) -> NSScrollView? {
        (view as? NSScrollView) ?? view.subviews.lazy.compactMap(scrollView).first
    }
    if let scroll = scrollView(editor), let document = scroll.documentView {
        let clip = scroll.contentView
        let bottom = document.isFlipped ? max(0, document.frame.height - clip.bounds.height) : 0
        clip.scroll(to: NSPoint(x: clip.bounds.minX, y: bottom))
        scroll.reflectScrolledClipView(clip)
        settle()
    }
    capture("runtime-editor", editor)
    nativeCheckClick(nativeCheckControl(editor, "runtime-editor-save", as: NSButton.self))
    form.draft.selectType(.acp)
    wait("保存提交时选定的 Claude 类型") { device.runtimeInstances.first { $0.id == source.id }?.typeId == .claudeCode && !device.isUpdatingAgents }
    let saved = try! transport.list().runtimeInstances.first { $0.id == source.id }!
    precondition(saved.id == source.id && saved.name == source.name && saved.gatewayId == source.gatewayId && saved.enabled == source.enabled)
    precondition(saved.settings["binary"] == targetSettings["binary"] && saved.settings["agentDir"] == targetSettings["agentDir"] && saved.settings["source-only"] == nil)
    precondition(saved.settings["automaticNaming"] == "true" && saved.settings["automaticNamingModel"] == namingModel)

    let overview = AgentSettingsController(store: device)
    let (overviewView, overviewWindow) = EnvironmentCheckUI.host(overview, width: 720, height: 580)
    func inline(_ field: AgentDetailController.InlineField) -> NSPopUpButton? {
        nativeCheckControl(overviewView, field.id, as: NSPopUpButton.self)
    }
    overview.showExecutableStatus(devin.id, field: nil)
    let devinModes = device.runtimeTypes.first { $0.id == .devin }!.permissionModes
    let ask = devinModes.first { $0.id == "ask" }!
    wait("显示 Devin 新会话权限") { inline(.permission)?.itemTitles.contains(ask.localizedLabel) == true }
    nativeCheckChoose(inline(.permission), title: ask.localizedLabel)
    wait("独立保存 Devin 权限") {
        device.defaultPermission(for: devin.id) == .fixed(mode: "ask") && !device.isUpdatingAgents
    }
    precondition(inline(.model)?.titleOfSelectedItem == "沿用上次" && inline(.effort)?.titleOfSelectedItem == "沿用上次")
    nativeCheckChoose(inline(.model), title: "代理默认")
    wait("更改模型策略不重置权限") {
        (try? device.newConversationChoice(for: devin.id)) == .chosen(choice: TurnChoice()) && !device.isUpdatingAgents
    }
    precondition(device.defaultPermission(for: devin.id) == .fixed(mode: "ask"))
    nativeCheckChoose(inline(.permission), title: "沿用上次")
    wait("恢复沿用上次权限不重置模型策略") {
        device.defaultPermission(for: devin.id) == .lastChosen && !device.isUpdatingAgents
    }
    precondition(inline(.model)?.titleOfSelectedItem == "代理默认")
    overview.showExecutableStatus(saved.id, field: nil)
    wait("切回 Claude 的权限选项") { inline(.permission)?.itemTitles.contains(permission.localizedLabel) == true }
    transport.withLockedFixtureFile("generic-config.json") {
        nativeCheckChoose(inline(.permission), title: permission.localizedLabel)
        wait("行内权限写入失败并恢复原选择") {
            inline(.permission)?.titleOfSelectedItem == "沿用上次" &&
                nativeCheckControl(overviewView, "settings-agent-permission-error", as: NSTextField.self) != nil
        }
    }
    capture("settings-agent-save-failure", overviewView)
    nativeCheckChoose(inline(.permission), title: permission.localizedLabel)
    wait("行内权限重试持久化") { device.defaultPermission(for: saved.id) == targetChoice && !device.isUpdatingAgents }
    precondition(nativeCheckControl(overviewView, "settings-agent-permission-error", as: NSTextField.self) == nil)
    nativeCheckChoose(inline(.environment), title: cage.name)
    wait("行内环境改绑") { device.executionCatalog?.connectionID(for: AgentID(saved.id)) == EnvironmentConnectionID(cage.id) && !device.isUpdatingAgents }
    let submittedBinding = HarnessRuntimeBinding.bound(runtimeId: cage.id, home: .managed)
    precondition(try! transport.executionCatalog().binding(for: AgentID(saved.id)) == submittedBinding)
    precondition((try? transport.runtimeExecution(id: saved.id)) == nil)
    precondition(inline(.naming)?.titleOfSelectedItem?.contains("合成命名模型") == true)
    precondition(!overviewWindow.isVisible)
    capture("runtime-editor-overview", overviewView)

    var sheet: RuntimeEditorController?
    overview.detail?.presentForCheck = { sheet = $0 }
    nativeCheckClick(nativeCheckButton(overviewView, "命名提示词"))
    let (promptView, promptWindow) = EnvironmentCheckUI.host(sheet!)
    wait("打开命名提示词的独立弹窗") { sheet?.draft.executionReady == true }
    let prompt = nativeCheckViews(promptView).compactMap { $0 as? NSTextView }.first {
        $0.accessibilityIdentifier() == "automaticNamingPrompt"
    }!
    prompt.string = namingPrompt
    prompt.didChangeText()
    capture("settings-agent-prompt", promptView)
    nativeCheckClick(nativeCheckControl(promptView, "runtime-editor-save", as: NSButton.self))
    wait("命名提示词持久化") {
        device.runtimeInstances.first { $0.id == saved.id }?.settings["automaticNamingPrompt"] == namingPrompt
    }
    precondition(try! transport.list().runtimeInstances.first { $0.id == saved.id }?.settings["automaticNamingPrompt"] == namingPrompt)
    promptWindow.close()
    overview.detail?.presentForCheck = nil
    let (_, reopenedWindow, reopened) = openEditor(device.runtimeInstances.first { $0.id == saved.id }!)
    precondition(reopened.draft.newConversationSelection == .lastChosen)
    precondition(reopened.draft.binding == submittedBinding && reopened.selectedEnvironmentID == cage.id && !reopenedWindow.isVisible)
    let choices = try! transport.composerChoices().runtimes.first { $0.runtimeId == saved.id }!
    precondition(try! device.newConversationChoice(for: saved.id) == .lastChosen)
    precondition(device.defaultPermission(for: saved.id) == targetChoice)
    precondition(choices.runtimeType == .acp && choices.lastChosen.model != nil)
    var lastPolicy = saved
    lastPolicy = try! runtimeWithNewConversationChoice(runtime: lastPolicy, choice: .lastChosen)
    precondition(try! runtimeStartChoice(runtime: lastPolicy, last: choices) == TurnChoice())
    precondition(!window.isVisible && !window.isKeyWindow && !NSApp.isActive && NSApp.activationPolicy() == .prohibited)
    note("PASS runtime editor: type draft and executable paths, inline permission rollback and retry, binding, naming prompt persistence, no window activation")

    func settings(selection: String) -> (NSView, NSWindow) {
        let controller = EnvironmentSettingsController(store: device, initialSelection: selection)
        return EnvironmentCheckUI.host(controller, width: 690, height: 525)
    }
    let cageController = EnvironmentSettingsController(store: device, initialSelection: cage.id)
    let (cageView, cageWindow) = EnvironmentCheckUI.host(cageController, width: 790, height: 620)
    let blocked = cageController.deletionAlert(device.executionEnvironments.first { $0.id == cage.id }!)
    precondition(!blocked.canDelete && blocked.alert.informativeText.contains(saved.name) && blocked.alert.buttons.count == 1,
                 "删除已被引用的环境时须列出代理并阻止删除")
    blocked.alert.layout()
    SettingsRedesignCheck.capture(blocked.alert.window, to: home, as: "runtime-delete-in-use")
    blocked.alert.window.close()
    capture("runtime-settings-cage", cageView)
    cageWindow.close()
    let local = device.executionEnvironments.first { $0.kind == .local }!
    func visibleText(_ text: String, in root: NSView) -> Bool {
        EnvironmentCheckUI.find(NSTextField.self, in: root) { $0.stringValue.contains(text) } != nil
    }
    func toggle(_ title: String, in root: NSView) {
        nativeCheckClick(nativeCheckButton(root, title))
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        root.layoutSubtreeIfNeeded()
    }

    let (localSettings, localWindow) = settings(selection: local.id)
    wait("本机可使用跨环境工作区和命令") {
        EnvironmentCheckUI.popup("runtime-workspace-add", in: localSettings)?.itemTitles.contains("跨环境工作区") == true &&
            EnvironmentCheckUI.button("agent-runtime-run-command", in: localSettings)?.isEnabled == true
    }
    precondition(visibleText("主机磁盘", in: localSettings))
    precondition(EnvironmentCheckUI.button("runtime-workspace-reload", in: localSettings) == nil)
    precondition(device.runtimeWorkspaces.catalogs[local.id] == nil && !localWindow.isVisible)
    capture("runtime-settings-local", localSettings)
    localWindow.close()

    device.applyProbeReport(sandboxReport)
    let sandboxController = EnvironmentSettingsController(store: device, initialSelection: sandbox.id)
    let (sandboxSettings, sandboxWindow) = EnvironmentCheckUI.host(sandboxController, width: 720, height: 550)
    let deletion = sandboxController.deletionAlert(device.executionEnvironments.first { $0.id == sandbox.id }!)
    precondition(deletion.canDelete && deletion.alert.buttons.last?.hasDestructiveAction == true)
    deletion.alert.layout()
    SettingsRedesignCheck.capture(deletion.alert.window, to: home, as: "runtime-delete")
    deletion.alert.window.close()
    let endpoint = ProcessInfo.processInfo.environment["VELUNE_CHECK_SANDBOX_ENDPOINT"]!
    func sandboxButton(_ id: String) -> NSButton? { EnvironmentCheckUI.button(id, in: sandboxSettings) }
    wait("沙箱在同页显示检测、规格与已加载的工作区") {
        sandboxSettings.layoutSubtreeIfNeeded()
        return ["检测", "native-check", "4 核 / 8 GiB", "已配置", "工作区"].allSatisfy {
            visibleText($0, in: sandboxSettings)
        } && sandboxButton("agent-runtime-edit")?.toolTip?.contains(endpoint) == true
            && sandboxButton("agent-runtime-run-command")?.isEnabled == true
            && device.runtimeWorkspaces.catalogs[sandbox.id]?.catalog != nil
    }
    precondition(!visibleText("引导程序", in: sandboxSettings), "正常检测只占一行")
    precondition(sandboxButton("agent-runtime-edit")?.menu?.items.map(\.title) == ["复制 Sandbox ID", "复制 Worker 端点"])
    var presentedEditor: NSViewController?
    sandboxController.presentForCheck = { presentedEditor = $0 }
    nativeCheckClick(sandboxButton("agent-runtime-edit"))
    wait("名称与连接进入独立弹窗") { presentedEditor is EnvironmentEditorController }
    let (connection, editWindow) = EnvironmentCheckUI.host(presentedEditor!)
    for (key, expected) in [("agent-runtime-sandbox-id", "native-check"), ("agent-runtime-worker-endpoint", endpoint)] {
        let field = EnvironmentCheckUI.field(key, in: connection)!
        precondition(field.stringValue == expected && field.isSelectable && field.isEditable)
    }
    editWindow.close()
    presentedEditor = nil
    let power = EnvironmentCheckUI.popup("agent-runtime-power", in: sandboxSettings)
    precondition(power?.itemTitles.contains("重启") == true && sandboxButton("停止")?.isEnabled == true)
    precondition(sandboxButton("agent-runtime-clear-credential") == nil)
    capture("runtime-settings-sandbox", sandboxSettings)
    let savedCrossCatalog = sandboxController.crossCatalog
    sandboxController.crossCatalog = .failed("目录服务暂时不可用")
    sandboxController.renderDetail()
    precondition(visibleText("目录服务暂时不可用", in: sandboxSettings) &&
        sandboxButton("agent-runtime-run-command")?.isEnabled == false)
    sandboxController.crossCatalog = savedCrossCatalog
    sandboxController.renderDetail()
    let addWorkspace = EnvironmentCheckUI.popup("runtime-workspace-add", in: sandboxSettings)!
    let cross = addWorkspace.itemArray.first { $0.title == "跨环境工作区" }!
    precondition(cross.isEnabled && NSApp.sendAction(cross.action!, to: cross.target, from: cross))
    precondition(presentedEditor is LogicalWorkspacesController)
    sandboxController.presentForCheck = nil
    presentedEditor = nil
    if let workspace = device.runtimeWorkspaces.catalogs[sandbox.id]?.catalog?.workspaces.first {
        toggle(workspace.name, in: sandboxSettings)
        precondition(visibleText(workspace.exchangeMode.workspaceTitle, in: sandboxSettings))
        sandboxController.renderDetail()
        precondition(visibleText("交换方式", in: sandboxSettings), "后台刷新应保留展开的工作区")
        capture("runtime-settings-workspace", sandboxSettings)
        toggle(workspace.name, in: sandboxSettings)
    }
    precondition(visibleText("重建环境时，临时文件可能丢失", in: sandboxSettings))
    sandboxWindow.setContentSize(NSSize(width: 720, height: 460))
    capture("runtime-settings-minimum", sandboxSettings)
    let name = EnvironmentCheckUI.find(NSTextField.self, in: sandboxSettings) { $0.accessibilityIdentifier() == "agent-runtime-name" }!
    let titleWidth = (name.stringValue as NSString).size(withAttributes: [.font: name.font!]).width
    precondition(name.bounds.width >= titleWidth, "最小窗口宽度下应完整显示短环境名称")
    let command = sandboxButton("agent-runtime-run-command")!
    let titleFrame = name.convert(name.bounds, to: sandboxSettings)
    let commandFrame = command.convert(command.bounds, to: sandboxSettings)
    precondition(abs(commandFrame.midY - titleFrame.midY) <= 8, "运行命令应与标题首行对齐")
    var longRuntime = device.executionEnvironments.first { $0.id == sandbox.id }!
    longRuntime.name = "合成运行环境 " + String(repeating: "Long Environment Name ", count: 6)
    let longPage = NSViewController()
    longPage.view = EnvironmentSurface()
    let longForm = SettingsFormView(style: .inspector)
    sandboxController.addDetails(longRuntime, to: longForm)
    ToolUI.pin(SettingsInspector.scroll(longForm), in: longPage.view)
    let (_, longWindow) = EnvironmentCheckUI.host(longPage, width: 480, height: 460)
    capture("runtime-settings-long-title", longPage.view)
    let longTitle = EnvironmentCheckUI.find(NSTextField.self, in: longPage.view) {
        $0.accessibilityIdentifier() == "agent-runtime-name"
    }!
    precondition(longTitle.stringValue == longRuntime.name && longTitle.bounds.height > name.bounds.height * 2,
                 "长环境名称应完整换行")
    longWindow.close()
    let savedConfiguration = try! sandboxController.configuration!.get()
    var longConnection = savedConfiguration
    let longEndpoint = "https://development-preview-sandbox-42.build-team-us-west.example.workers.dev"
    let longID = "sandbox-development-42-36b6f70b723b4693a795e4469381aabc"
    longConnection.runtime.spec = .cloudflareSandbox(endpointUrl: longEndpoint, sandboxId: longID, managedHomeRoot: nil, remoteResourcesDirectory: nil)
    sandboxController.configuration = .success(longConnection)
    sandboxController.renderDetail()
    let identity = sandboxButton("agent-runtime-edit")!
    for value in [longID, longEndpoint] {
        precondition(identity.toolTip?.contains(value) == true && (identity.accessibilityValue() as? String)?.contains(value) == true)
    }
    capture("runtime-settings-long-sandbox", sandboxSettings)
    let defaultAppearance = AppearancePreferences.shared.values
    AppearancePreferences.shared.values.zoomPercent = 125
    settle()
    precondition(sandboxController.selectedID == sandbox.id && sandboxController.table.selection == [sandbox.id],
                 "调整字号应保留选中的环境与对应详情")
    capture("runtime-settings-long-125", sandboxSettings)
    if let workspaceAction = EnvironmentCheckUI.popup("runtime-workspace-add", in: sandboxSettings) {
        workspaceAction.scrollToVisible(workspaceAction.bounds.insetBy(dx: 0, dy: -8))
        capture("runtime-settings-long-125-workspace", sandboxSettings)
        precondition(workspaceAction.visibleRect.height >= workspaceAction.bounds.height - 1,
                     "125% 下应能滚动到完整的工作区操作")
    }
    AppearancePreferences.shared.values = defaultAppearance
    settle()
    precondition(sandboxController.selectedID == sandbox.id && sandboxController.table.selection == [sandbox.id])
    sandboxController.configuration = .success(savedConfiguration)
    sandboxController.renderDetail()
    sandboxWindow.setContentSize(NSSize(width: 790, height: 620))

    guard let environmentToggle = nativeCheckControl(sandboxSettings, "settings-environment-enabled", as: NSSwitch.self) else {
        preconditionFailure("运行环境详情缺少启用开关")
    }
    precondition(environmentToggle.state == .on && environmentToggle.isEnabled)
    precondition(nativeCheckTableMenu(sandboxController.table, id: sandbox.id, window: sandboxWindow)?.items.contains { $0.title == L10n.text("停用") } == true,
                 "运行环境列表行菜单缺少停用")
    environmentToggle.state = .off
    nativeCheckClick(environmentToggle)
    wait("停用运行环境后更新列表") {
        device.executionEnvironments.first { $0.id == sandbox.id }?.enabled == false
    }
    settle()
    let disabledEnvironmentRow = sandboxController.table.rows.first { $0.id == sandbox.id }
    precondition(disabledEnvironmentRow?.trailing == L10n.text("已停用") && disabledEnvironmentRow?.muted == true,
                 "停用运行环境后应原位变灰并标记")
    precondition(nativeCheckTableMenu(sandboxController.table, id: sandbox.id, window: sandboxWindow)?.items.contains { $0.title == L10n.text("启用") } == true,
                 "停用的运行环境列表行菜单缺少启用")
    precondition(sandboxButton("agent-runtime-run-command")?.isEnabled == false,
                 "停用运行环境后不能再打开会连接环境的运行命令")
    precondition(sandboxButton("agent-runtime-probe")?.isEnabled == false,
                 "停用运行环境后不能再启动检测")
    precondition(sandboxButton("runtime-workspace-reload")?.isEnabled == false,
                 "停用运行环境后不能再刷新远端工作区")
    precondition(EnvironmentCheckUI.popup("runtime-workspace-add", in: sandboxSettings)?.isEnabled == false,
                 "停用运行环境后不能再添加工作区")
    precondition(EnvironmentCheckUI.popup("agent-runtime-power", in: sandboxSettings)?.isEnabled == false,
                 "停用运行环境后其他运行控制应禁用")
    precondition(sandboxButton("停止")?.isEnabled == true,
                 "运行中的环境即使停用也必须保留停止入口")
    precondition(sandboxButton("agent-runtime-edit")?.isEnabled == true &&
                 sandboxButton("agent-runtime-credential")?.isEnabled == true,
                 "停用运行环境后仍应能编辑本地连接配置和凭据")
    capture("runtime-settings-environment-disabled", sandboxSettings)
    environmentToggle.state = .on
    nativeCheckClick(environmentToggle)
    wait("重新启用运行环境后恢复列表") {
        device.executionEnvironments.first { $0.id == sandbox.id }?.enabled == true
    }
    settle()

    var failed = sandboxReport
    failed.health.connection = .unavailable(reason: "沙箱拒绝连接")
    failed.health.lifecycleState = .stopped
    failed.hasAuthToken = false
    device.applyProbeReport(failed)
    capture("runtime-settings-failure", sandboxSettings)
    precondition(visibleText("沙箱拒绝连接", in: sandboxSettings), "连接失败应在连接分组中显示具体原因")
    precondition(sandboxButton("启动")?.isEnabled == true, "环境停止时应可以启动")
    precondition(sandboxButton("agent-runtime-credential")?.accessibilityValue() as? String == "已配置", "检测失败应保留已保存的凭据状态")
    var stopped = sandboxReport
    stopped.health.lifecycleState = .stopped
    device.applyProbeReport(stopped)
    wait("停止的运行环境应在侧栏标出") {
        sandboxController.table.rows.first { $0.id == sandbox.id }?.trailing == "已停止"
    }
    capture("runtime-settings-stopped", sandboxSettings)
    device.applyProbeReport(failed)
    wait("准备重试失败的检测") { visibleText("沙箱拒绝连接", in: sandboxSettings) }
    nativeCheckClick(sandboxButton("agent-runtime-probe"))
    wait("重试后移除失败详情") {
        !visibleText("沙箱拒绝连接", in: sandboxSettings) && sandboxButton("agent-runtime-probe")?.isEnabled == true
    }
    failed.health.connection = .unknown(reason: "沙箱连接超时")
    failed.health.lifecycleState = .unknown
    device.applyProbeReport(failed)
    wait("连接状态未知时显示超时原因") { visibleText("沙箱连接超时", in: sandboxSettings) }
    nativeCheckClick(sandboxButton("agent-runtime-probe"))
    wait("恢复后清除连接错误") { !visibleText("沙箱连接超时", in: sandboxSettings) }
    precondition(device.executionEnvironments.first { $0.id == sandbox.id }?.auth == .configured)
    precondition(!sandboxWindow.isVisible && !NSApp.isActive)
    sandboxWindow.close()
    note("PASS environment overview: direct checks and retry, retained credentials, scoped inventory, Add menu, copy and lifecycle actions")

    let connectionEditor = EnvironmentEditorController(store: device, request: .connection(sandbox), onSaved: { _ in })
    let (connectionHost, connectionWindow) = EnvironmentCheckUI.host(connectionEditor, width: 535, height: 460)
    wait("加载 Cloudflare 编辑表单") {
        nativeCheckControl(connectionHost, "agent-runtime-fetch-sandboxes", as: NSButton.self)?.isEnabled == true
    }
    nativeCheckClick(nativeCheckControl(connectionHost, "agent-runtime-fetch-sandboxes", as: NSButton.self))
    wait("使用保存的凭据读取沙箱列表") {
        nativeCheckControl(connectionHost, "agent-runtime-sandbox-picker", as: NSPopUpButton.self)?.itemTitles.contains("build-box") == true
    }
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    let sandboxField = EnvironmentCheckUI.field("agent-runtime-sandbox-id", in: connectionHost)!
    let sandboxPicker = EnvironmentCheckUI.popup("agent-runtime-sandbox-picker", in: connectionHost)!
    nativeCheckChoose(sandboxPicker, title: "build-box")
    precondition(sandboxField.stringValue == "build-box" && sandboxPicker.indexOfSelectedItem == 0)
    nativeCheckEdit(sandboxField, value: "manual-id")
    precondition(sandboxPicker.indexOfSelectedItem == 0 && EnvironmentCheckUI.field("辅助资源目录", in: connectionHost) == nil)
    connectionHost.layoutSubtreeIfNeeded()
    let fieldRect = sandboxField.convert(sandboxField.bounds, to: connectionHost)
    let pickerRect = sandboxPicker.convert(sandboxPicker.bounds, to: connectionHost)
    precondition(!fieldRect.intersects(pickerRect) && fieldRect.width > 80)
    capture("runtime-editor-cloudflare-connection", connectionHost)
    nativeCheckEdit(sandboxField, value: " ")
    precondition(EnvironmentCheckUI.button("agent-runtime-save", in: connectionHost)?.isEnabled == false)
    nativeCheckEdit(sandboxField, value: "manual-id")
    precondition(EnvironmentCheckUI.button("agent-runtime-save", in: connectionHost)?.isEnabled == true)
    toggle("高级选项", in: connectionHost)
    precondition(EnvironmentCheckUI.field("辅助资源目录", in: connectionHost) != nil)
    capture("runtime-editor-cloudflare-advanced", connectionHost)
    precondition(!connectionWindow.isVisible)
    connectionWindow.contentView = nil
    note("PASS Local and Cloudflare detail render v17 lifecycle and storage fields; Cloudflare connection editor shows endpoint and ID, overview shows health, credential status and zero-Harness command entry")

    for (name, request) in [
        ("runtime-editor-governance", AgentRuntimeEditorRequest.governance(sandbox, sandboxReport.health.capabilities)),
        ("runtime-editor-credential", .credential(device.executionEnvironments.first { $0.id == sandbox.id }!))
    ] {
        let controller = EnvironmentEditorController(store: device, request: request, onSaved: { _ in })
        let (view, window) = EnvironmentCheckUI.host(controller)
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        capture(name, view)
        if case .governance = request {
            precondition(EnvironmentCheckUI.field("HTTP_PROXY", in: view) == nil)
            toggle("网络代理", in: view)
            precondition(EnvironmentCheckUI.field("HTTP_PROXY", in: view) != nil)
            let lastField = EnvironmentCheckUI.field("NO_PROXY", in: view)!
            lastField.scrollToVisible(lastField.bounds)
            view.layoutSubtreeIfNeeded()
            precondition(lastField.visibleRect.height >= lastField.bounds.height - 1)
            capture("runtime-editor-proxy", view)
        } else {
            precondition(EnvironmentCheckUI.button("agent-runtime-save", in: view)?.isEnabled == false)
            capture("runtime-editor-credential", view)
            EnvironmentCheckUI.enter("agent-runtime-token", "synthetic-example", in: view)
            precondition(EnvironmentCheckUI.button("agent-runtime-save", in: view)?.isEnabled == true)
            precondition(EnvironmentCheckUI.button("agent-runtime-clear-credential", in: view) != nil &&
                         EnvironmentCheckUI.field("agent-runtime-token", in: view) is NSSecureTextField)
        }
        precondition(!window.isVisible && !window.isKeyWindow && !NSApp.isActive)
        window.contentView = nil
    }
    note("PASS settings reads the selected runtime's saved connection and governance, shows only credential status, and leaves the Local single-runtime inventory unloaded")

    var desired = sandbox.environmentSettings
    desired.timezone = "UTC"
    let expected = desired
    do {
        try transport.withLockedFixtureFile("generic-config.json") {
            _ = try transport.catalogOperation(.write, source: "simulateCloudflareCatalogFailure") {
                try $0.configureAgentRuntime(runtimeId: sandbox.id, settings: expected)
            }
        }
        preconditionFailure("应保留本地提交失败的待生效配置")
    } catch {
        precondition(AppProblem.failure(error).code == "runtime_environment_configuration_accepted")
    }
    let deferred = try! transport.catalogOperation(.read, source: "readPendingCloudflareConfiguration") {
        try $0.readAgentRuntime(runtimeId: sandbox.id)
    }
    precondition(deferred.configurationReconciliation == .pending && deferred.runtime.environmentSettings == sandbox.environmentSettings)
    var savedSandbox: String?
    let retryEditor = EnvironmentEditorController(store: device,
        request: .governance(deferred.runtime, sandboxReport.health.capabilities, deferred.configurationReconciliation),
        onSaved: { savedSandbox = $0 })
    let (retryHost, retryWindow) = EnvironmentCheckUI.host(retryEditor, width: 535, height: 460)
    nativeCheckClick(nativeCheckControl(retryHost, "agent-runtime-reconcile", as: NSButton.self))
    wait("重新应用待生效的 Cloudflare 配置") { savedSandbox == sandbox.id }
    let settled = try! transport.catalogOperation(.read, source: "readSettledCloudflareConfiguration") {
        try $0.readAgentRuntime(runtimeId: sandbox.id)
    }
    precondition(settled.configurationReconciliation == nil && settled.runtime.environmentSettings == expected)
    precondition(!retryWindow.isVisible && !NSApp.isActive)
    retryWindow.contentView = nil
    note("PASS Cloudflare governance: retry applies the saved intent and clears the pending indication")

    let locator = DeviceLocator(relayUrls: [], directAddresses: [], lookupUrls: [])
    let sampleContacts = [
        DeviceContact(peerId: "49adbdb0selfpeer", name: "My Mac", locator: locator, confirmation: .confirmed(attemptId: "a0"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "76cfed6fwinpc001", name: "Windows PC", locator: locator, confirmation: .confirmed(attemptId: "a1"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "8fcc7d58samehost", name: "My Mac", locator: locator, confirmation: .confirmed(attemptId: "a2"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "8fcc7d58samehost", name: "My Mac", locator: locator, confirmation: .confirmed(attemptId: "a2"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "99999999pending1", name: "Pending Host", locator: locator, confirmation: .pending(attemptId: "a3"), paused: false, locatorSource: .pairingOffer, hostsSessions: true),
        DeviceContact(peerId: "11111111duppeer1", name: "Build Box", locator: locator, confirmation: .confirmed(attemptId: "a4"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "22222222duppeer2", name: "Build Box", locator: locator, confirmation: .confirmed(attemptId: "a5"), paused: false, locatorSource: .authenticatedPeer, hostsSessions: true),
        DeviceContact(peerId: "33333333paused01", name: "Paused Host", locator: locator, confirmation: .confirmed(attemptId: "a6"), paused: true, locatorSource: .authenticatedPeer, hostsSessions: true),
    ]
    let resolvedPeers = DeviceWindowSelectionModel.resolvePeers(from: sampleContacts, localDeviceID: "49adbdb0selfpeer")
    precondition(resolvedPeers.map(\.id) == ["76cfed6fwinpc001", "8fcc7d58samehost", "11111111duppeer1", "22222222duppeer2"])
    precondition(resolvedPeers.map(\.name) == ["Windows PC", "My Mac", "Build Box", "Build Box"])

    let offlinePeer = "76cfed6fwinpc001"
    let offlineTransport = Transport(stateDirectory: home.appendingPathComponent("offline-peer"),
                                     telemetry: .failure(TransportError.unavailable), remote: {
        throw TransportError.rejected("远控请求超时")
    })
    let offlineStore = DeviceStore(transport: offlineTransport, peerID: offlinePeer)
    offlineStore.setRuntimeCatalogErrorForCheck("远控请求超时")
    let hub = Wave4SettingsCheck.installDevices(stateDirectory: home.appendingPathComponent("offline-catalog"),
                                           local: device, peerID: offlinePeer, peer: offlineStore)
    let navigator = SettingsNavigator()
    let offlineSettings = SettingsWindowController(store: device, navigator: navigator, hub: hub)
    navigator.open(.environments, peer: offlinePeer)
    let offlineWindow = offlineSettings.window!
    let offlineHost = offlineSettings.currentPage!.view
    offlineHost.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    offlineHost.layoutSubtreeIfNeeded()
    guard let offlinePicker = popups(offlineHost).first(where: { $0.accessibilityLabel() == "运行环境" }),
          offlinePicker.titleOfSelectedItem == "合成执行设备", offlinePicker.numberOfItems > 1 else {
        preconditionFailure("离线节点应保留选择，并允许切换到可用环境")
    }
    let pickerInHost = offlinePicker.convert(offlinePicker.bounds, to: offlineHost)
    let topOffset = offlineHost.isFlipped ? pickerInHost.minY : (offlineHost.bounds.height - pickerInHost.maxY)
    precondition(topOffset >= 0 && topOffset < 40, "离线时环境选择器应固定在顶部，实际 topOffset=\(topOffset)")
    precondition(nativeCheckText(in: offlineHost).contains("无法读取设备配置") && !offlineWindow.isVisible)
    capture("runtime-settings-offline", offlineHost)
    offlinePicker.selectItem(at: 0)
    Wave4SettingsCheck.performAction(offlinePicker, description: "从离线节点切回本机环境")
    Wave4SettingsCheck.settle(offlineWindow)
    let current = (offlineSettings.currentPage as? CatalogSettingsController)?.contentController
    precondition(current?.store === device && current?.selectedID != nil, "离线路径不应挡住本机环境的配置")
    offlineWindow.close()
    note("PASS execution device disambiguation and offline catalog settings top-aligned layout")
    exit(0)
}
#endif
