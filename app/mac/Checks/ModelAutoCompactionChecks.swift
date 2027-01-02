#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func modelAutoCompactionChecks(home: URL) -> Never {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    func wait(_ operation: String, _ ready: () -> Bool) {
        let until = Date().addingTimeInterval(10)
        while !ready(), Date() < until { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(ready(), "等待模型自动压缩验收超时：\(operation)")
    }

    let transport = Transport(stateDirectory: home.appendingPathComponent("model-compaction"), resourcesDirectory: Bundle.main.resourceURL!)
    let inventory = try! transport.list()
    let gatewayID = inventory.gateways.first?.id ?? "default"
    let savedProvider = try! transport.saveProvider(gatewayID: gatewayID, provider: ProviderDraft(
        id: "synthetic-compaction-provider", name: "合成提供商", protocol: .messages, endpoint: "http://127.0.0.1:1/v1",
        executionBackend: .http, requestProfile: .native, authenticationSource: .apiKey, quotaSource: .none,
        models: [ProviderModel(recordKey: "", providerModelId: "synthetic-managed", nickname: "合成托管模型",
                               contextWindow: 1_000_000, maxOutputTokens: 32_000)], quotaLimits: [], codexClientVersion: nil),
        authenticationEdit: .setApiKey(value: "synthetic"))
    let provider = savedProvider.gateways.flatMap(\.providers).first { $0.id == "synthetic-compaction-provider" }!
    let key = provider.models[0].recordKey
    let route = ModelRoute(recordKey: "synthetic-compaction-route", name: "合成聚合路由", members: [key],
                           strategy: .order, weights: [:], sticky: false)
    _ = try! transport.saveModelRoute(gatewayID: gatewayID, route: route)
    let execution = RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil)
    let agentDirectory = home.appendingPathComponent("unavailable-agent-home", isDirectory: true)
    try! FileManager.default.createDirectory(at: agentDirectory, withIntermediateDirectories: true)
    let first = RuntimeInstance(enabled: true, id: "compaction-claude", name: "合成 Claude",
                                typeId: .claudeCode, gatewayId: gatewayID,
                                settings: ["binary": home.appendingPathComponent("unavailable-claude").path, "agentDir": agentDirectory.path])
    let second = RuntimeInstance(enabled: false, id: "compaction-claude-disabled", name: "已停用的合成 Claude",
                                 typeId: .claudeCode, gatewayId: gatewayID, settings: [:])
    let acp = RuntimeInstance(enabled: true, id: "compaction-acp", name: "合成 ACP",
                              typeId: .acp, gatewayId: gatewayID, settings: ["binary": home.appendingPathComponent("unavailable-acp").path])
    _ = try! transport.upsertRuntime(first, execution: execution)
    _ = try! transport.upsertRuntime(second, execution: execution)
    _ = try! transport.upsertRuntime(acp, execution: execution, launch: AcpLaunch(args: [], environment: [:]))
    let managed = ModelSelection.managed(modelRecordKey: key)
    let managedRoute = ModelSelection.managed(modelRecordKey: route.recordKey)
    let retired = ModelSelection.native(providerId: nil, modelId: "synthetic-retired-model")
    let current = ModelSelection.native(providerId: nil, modelId: "synthetic-current-model")
    _ = try! transport.setRuntimeModelAutoCompaction(runtimeID: first.id, model: managed, setting: .claude(windowTokens: 700_000))
    _ = try! transport.setRuntimeModelAutoCompaction(runtimeID: first.id, model: managedRoute, setting: .claude(windowTokens: 850_000))
    _ = try! transport.setRuntimeModelAutoCompaction(runtimeID: first.id, model: retired, setting: .claude(windowTokens: 500_000))
    let inactiveAcp = ModelSelection.native(providerId: nil, modelId: "synthetic-acp-retired")
    _ = try! transport.setRuntimeModelAutoCompaction(runtimeID: acp.id, model: inactiveAcp, setting: .acp(optionId: "auto_compaction", value: .boolean(false)))

    let device = DeviceStore(transport: transport)
    device.applyList(try! transport.list())
    var hiddenWindows: [NSWindow] = []
    @discardableResult func mount(_ controller: NSViewController, width: CGFloat, height: CGFloat) -> NSView {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: height),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentViewController = controller
        window.setContentSize(NSSize(width: width, height: height))
        let host = controller.view
        host.wantsLayer = true
        host.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        host.layoutSubtreeIfNeeded()
        hiddenWindows.append(window)
        return host
    }

    func control<T: NSView>(_ id: String, in view: NSView, as type: T.Type) -> T? {
        if let match = view as? T, match.accessibilityIdentifier() == id { return match }
        for view in view.subviews {
            if let match = control(id, in: view, as: type) { return match }
        }
        return nil
    }

    func disclosureButton(_ title: String, in view: NSView) -> NSButton? {
        if let button = view as? NSButton, button.title == title { return button }
        for child in view.subviews {
            if let button = disclosureButton(title, in: child) { return button }
        }
        return nil
    }

    func expand(_ title: String, in view: NSView) {
        guard let button = disclosureButton(title, in: view) else { fatalError("找不到折叠区：\(title)") }
        button.performClick(nil)
        view.layoutSubtreeIfNeeded()
    }

    func editValue(_ value: String, in view: NSView) {
        let field = control("model-auto-compaction-value", in: view, as: NSTextField.self)!
        field.stringValue = value
        field.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: field))
    }

    func clickSave(in view: NSView) {
        let button = control("model-auto-compaction-save", in: view, as: NSButton.self)!
        precondition(button.isEnabled, button.toolTip ?? button.title)
        button.performClick(nil)
    }

    func read(_ model: ModelSelection, runtimeID: String = "compaction-claude") -> AutoCompactionSetting? {
        let instance = try! transport.list().runtimeInstances.first { $0.id == runtimeID }!
        let entries = try! runtimeModelAutoCompactions(runtime: instance)
        return entries.first { $0.model == model }?.setting
    }

    let providerEditor = ProviderEditorController(store: device, provider: provider, dismiss: {})
    let providerView = mount(providerEditor, width: 685, height: 550)
    let modelList = control("provider-editor-list", in: providerView, as: NSTableView.self)!
    wait("读取提供商模型编辑器") { !device.isLoading }
    modelList.selectRowIndexes(IndexSet(integer: modelList.numberOfRows - 1), byExtendingSelection: false)
    let modelTarget = providerEditor.selectedCompactionTarget!
    precondition(modelTarget.model == managed && modelTarget.title == "合成托管模型")
    expand("自动压缩", in: providerView)
    precondition(control("model-config-auto-compaction", in: providerView, as: NSButton.self)?.isEnabled == true)
    control("provider-add-model", in: providerView, as: NSButton.self)?.performClick(nil)
    precondition(providerEditor.selectedCompactionTarget == nil)
    expand("自动压缩", in: providerView)
    precondition(control("model-config-auto-compaction", in: providerView, as: NSButton.self)?.isEnabled == false)

    let routes = ModelRoutesController(store: device)
    let routeView = mount(routes, width: 790, height: 600)
    let routeTarget = routes.compactionTarget!
    precondition(routeTarget.model == managedRoute && routeTarget.title == route.name)
    precondition(control("model-config-auto-compaction", in: routeView, as: NSButton.self)?.isEnabled == true)
    let draftRoute = ModelRoute(recordKey: "", name: "", members: [key], strategy: .order, weights: [:], sticky: false)
    let draftEditor = ModelRouteEditorController(store: device, route: draftRoute, dismiss: {})
    let draftView = mount(draftEditor, width: 610, height: 550)
    precondition(control("model-config-auto-compaction", in: draftView, as: NSButton.self) == nil,
                 "新建草稿不能改变已保存路由的压缩策略")
    precondition(Set(modelTarget.runtimes(in: device).map(\.id)).isSuperset(of: [first.id, second.id]))
    precondition(!routeTarget.runtimes(in: device).contains { $0.id == acp.id })
    note("PASS saved provider model and route controls expose their own model identity; drafts cannot set policies; generic ACP is not a managed runtime choice")

    func edit(_ target: ModelAutoCompactionTarget, capture: Bool = false) -> NSView {
        wait("等待配置刷新") { !device.isLoading }
        let host = mount(RuntimeAutoCompactionController(store: device, target: target, dismiss: {}), width: 450, height: 300)
        if capture {
            host.layoutSubtreeIfNeeded()
            guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("无法绘制自动压缩编辑器") }
            host.cacheDisplay(in: host.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent("model-auto-compaction.png"))
        }
        return host
    }

    func value(in view: NSView) -> String {
        control("model-auto-compaction-value", in: view, as: NSTextField.self)!.stringValue
    }

    let form = edit(modelTarget, capture: true)
    let runtime = control("model-auto-compaction-runtime", in: form, as: NSPopUpButton.self)!
    precondition(runtime.titleOfSelectedItem == first.name && value(in: form) == "700K")
    editValue("720K", in: form)
    precondition(!runtime.isEnabled && runtime.titleOfSelectedItem == first.name, "编辑时不能切换实例")
    clickSave(in: form)
    wait("覆盖原有托管模型设置") { read(managed) == .claude(windowTokens: 720_000) }
    let another = edit(modelTarget)
    let select = control("model-auto-compaction-runtime", in: another, as: NSPopUpButton.self)!
    precondition(select.isEnabled)
    select.selectItem(withTitle: "\(second.name)（已停用）")
    select.sendAction(select.action, to: select.target)
    precondition(value(in: another).isEmpty)
    editValue("600K", in: another)
    clickSave(in: another)
    wait("独立保存第二个实例") { read(managed, runtimeID: second.id) == .claude(windowTokens: 600_000) }
    let routeForm = edit(routeTarget)
    precondition(value(in: routeForm) == "850K")
    editValue("", in: routeForm)
    clickSave(in: routeForm)
    wait("路由恢复默认") { read(managedRoute) == nil }
    precondition(read(managed) == .claude(windowTokens: 720_000))
    note("PASS existing policies are loaded, provider-model override is scoped to the selected instance, and resetting the route preserves other settings")

    func next(_ runtime: RuntimeInstance, model: ModelSelection?, catalog: [RuntimeModel]) -> NextTurn {
        resolveNextTurn(input: NextTurnInput(runtimeId: runtime.id,
            runtimeType: device.runtimeTypes.first { $0.id == runtime.typeId }, providers: [], catalog: RuntimeModelCatalog.preview(catalog).observation,
            kept: TurnChoice(model: model), newConversation: .chosen(choice: TurnChoice())))
    }
    let nativeCatalog = [RuntimeModel(selection: current, name: "合成原生模型", reasoningEfforts: [])]
    let nativeNext = next(first, model: current, catalog: nativeCatalog)
    let nativeTab = ConversationStore.modelAutoCompactionCheckTab(device: device, next: nativeNext)
    let context = ComposerContext(tab: nativeTab, model: ComposerModel())
    let targets = context.nativeModelAutoCompactionTargets
    precondition(targets.selected?.model == current && targets.selected?.runtimes(in: device).map(\.id) == [first.id])
    precondition(targets.retained.map(\.model) == [retired])
    let retainedForm = edit(targets.retained[0])
    precondition(value(in: retainedForm) == "500K")
    editValue("", in: retainedForm)
    clickSave(in: retainedForm)
    wait("目录外原生模型恢复默认") { read(retired) == nil }
    let defaultTab = ConversationStore.modelAutoCompactionCheckTab(device: device, next: next(first, model: nil, catalog: nativeCatalog))
    precondition(ComposerContext(tab: defaultTab, model: ComposerModel()).nativeModelAutoCompactionTargets.selected == nil)
    let readOnlyDevice = DeviceStore.preview()
    readOnlyDevice.applyList(try! transport.list())
    let readOnly = ConversationStore.modelAutoCompactionCheckTab(device: readOnlyDevice, next: nativeNext)
    precondition(ComposerContext(tab: readOnly, model: ComposerModel()).modelAutoCompactionRuntime == nil)

    let agentModel = ModelSelection.native(providerId: nil, modelId: "synthetic-acp-current")
    let otherModel = ModelSelection.native(providerId: nil, modelId: "synthetic-acp-pending")
    let options = [
        AcpConfigOption(id: "model", name: "模型", description: nil, category: "model", value: .select("synthetic-acp-current"), choices: []),
        AcpConfigOption(id: "auto_compaction", name: "自动压缩", description: nil, category: nil, value: .boolean(true), choices: [])
    ]
    let agentNext = next(acp, model: agentModel, catalog: [RuntimeModel(selection: agentModel, name: "合成 ACP 模型", reasoningEfforts: [])])
    let agent = ConversationStore.modelAutoCompactionCheckTab(device: device, next: agentNext, options: options)
    precondition(agent.store.acpAutoCompactionModel(runtimeID: acp.id, selectedModel: agentModel) == agentModel)
    precondition(agent.store.acpAutoCompactionModel(runtimeID: acp.id, selectedModel: otherModel) == nil)
    precondition(agent.store.acpAutoCompactionModel(runtimeID: first.id, selectedModel: agentModel) == nil)
    precondition(agent.store.acpAutoCompactionOptions.map(\.id) == ["auto_compaction"])
    let inactiveAcpTargets = ComposerContext(tab: agent, model: ComposerModel()).nativeModelAutoCompactionTargets.retained
    precondition(inactiveAcpTargets.map(\.model) == [inactiveAcp])
    let inactiveAcpForm = edit(inactiveAcpTargets[0])
    precondition(control("model-auto-compaction-saved-value", in: inactiveAcpForm, as: NSTextField.self)?.stringValue == "auto_compaction：关闭")
    clickSave(in: inactiveAcpForm)
    wait("未加载 ACP 模型恢复默认") { read(inactiveAcp, runtimeID: acp.id) == nil }
    note("PASS composer model menu resolves the exact next-turn model and runtime, retains unlisted native overrides for clearing, and rejects a mismatched ACP session or unwritable device")

    precondition(hiddenWindows.allSatisfy { !$0.isVisible && !$0.isKeyWindow } && !NSApp.isActive && NSApp.activationPolicy() == .prohibited)
    exit(0)
}
#endif
