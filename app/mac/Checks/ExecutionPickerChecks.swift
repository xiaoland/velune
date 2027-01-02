#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func checkExecutionPickers(directory: URL? = nil) {
    precondition(NSApp.activationPolicy() == .prohibited)
    let local = DeviceStore.preview()
    let remote = DeviceStore.preview(peerID: "synthetic-picker-peer")
    // Transport marks even a peer's built-in environment as remote to this Mac.
    let environment = AgentRuntimeSummary(id: "peer-local", name: "设备本地", kind: .local, filesystem: "local", builtIn: true,
        capabilities: .init(processExecution: true, nativeFileAccess: true, workspacePaths: .host,
            probeEnvironment: true, interactiveStdio: true, supportsProxy: false, supportsTimezone: false,
            supportsLocale: false, restartEnvironment: false, resizeCompute: false, hostingMode: .openHost,
            startEnvironment: false, stopEnvironment: false, environmentToHostLoopback: .direct,
            hostToEnvironmentPorts: .direct, externalActivityObservation: false), health: nil, auth: .notApplicable)
    let harnesses = remote.enabledRuntimeInstances.map {
        AgentHarnessSummary(id: $0.id, name: $0.name, enabled: true, typeId: $0.typeId, gatewayId: $0.gatewayId,
                            runtimeBinding: .bound(runtimeId: environment.id, home: .inherit), settings: $0.settings)
    }
    remote.applyCatalog(.init(environments: [environment], agents: harnesses, isRemote: true))
    precondition(remote.executionCatalog?.connectionID(for: AgentID(harnesses[0].id)) == EnvironmentConnectionID(environment.id))
    precondition(remote.runsOnDevice(harnesses[0].id) && remote.location(ofAgent: harnesses[0].id) == .remote(environment.name))
    let workspace = ConversationWindowModel(application: local, kind: .workspace)
    workspace.aggregated.updateDevices([
        .init(peerID: nil, store: local, name: "合成本机"),
        .init(peerID: remote.peerID, store: remote, name: "合成远程设备")
    ])
    guard let source = workspace.openNewConversationTab(cwd: "/") else { preconditionFailure("无法建立合成草稿") }
    let bar = ExecutionBarView()
    let (who, whereTo) = bar.checkPreparePickers()
    func refresh(_ tab: ConversationTab? = nil) {
        bar.update(context: workspace.composerContext(for: tab ?? workspace.focused), window: workspace)
    }

    let runtime = workspace.composerContext(for: source).nextTurnAgentID!
    var models: [RuntimeModel] = (0..<28).map { index in
        RuntimeModel(selection: .native(providerId: "synthetic", modelId: "shared-check-\(index)"),
                     name: "合成目录模型 \(index)", reasoningEfforts: ["low", "high"], isDefault: index == 0)
    }
    models[1].reasoningEfforts = ["low", "medium", "xhigh"]
    models[2].reasoningEfforts = []
    func setCatalog(_ catalog: RuntimeModelCatalog) {
        source.store.checkAccess.seedModelCatalog(catalog, runtimeID: runtime)
        source.store.checkAccess.refreshNextTurn()
        refresh(source)
    }
    refresh(source)
    setCatalog(.ready(models))
    let draft = workspace.composerContext(for: source)
    draft.selectModel(models[0].selection)
    workspace.composerContext(for: source).selectEffort("high")
    refresh(source)
    precondition(bar.choicesView.arrangedSubviews.filter { !$0.isHidden }.map { $0.accessibilityIdentifier() }
                 == ["composer-execution-location", "composer-agent-model"], "新会话底栏依次显示项目和执行摘要")
    guard let agent = composerCheckButton(in: who.view, id: "composer-agent-choices"),
          let effort = composerCheckButton(in: who.view, id: "composer-effort-choices"),
          let name = local.runtimeInstances.first(where: { $0.id == runtime })?.name else {
        preconditionFailure("缺少代理和推理选项")
    }
    precondition(agent.title == name && agent.accessibilityLabel() == L10n.text("代理") && agent.accessibilityValue() as? String == name)
    precondition(effort.title == "high" && effort.accessibilityLabel() == L10n.text("推理强度") && effort.accessibilityValue() as? String == "high")
    precondition(composerCheckButton(in: who.view, id: "composer-execution-options")?.isEnabled == true)
    precondition(composerCheckButton(in: bar.choicesView, id: "composer-execution-location")?.title == L10n.text("无项目")
                 && source.store.loadedConversationWorkingDirectory == "/", "根目录不应成为项目名，也不应改变实际路径")
    precondition(who.view.fittingSize.width >= 414, "模型筛选应保留可读的原生面板宽度")

    let chooserWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 425, height: 395), styleMask: [.borderless],
                                 backing: .buffered, defer: false)
    mountExecutionPicker(who, in: chooserWindow, size: AgentModelPickerController.contentSize)
    let list = who.checkList
    who.view.layoutSubtreeIfNeeded()
    let more = composerCheckButton(in: who.view, id: "composer-execution-options")!
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-ready.png", directory: directory)
    func checkLayout(_ buttons: [NSButton]) {
        who.view.layoutSubtreeIfNeeded()
        let footer = buttons.map { $0.superview!.convert($0.alignmentRect(forFrame: $0.frame), to: nil) }
        let scroller = list.scroll.convert(list.scroll.bounds, to: nil)
        precondition(footer.allSatisfy { $0.maxY <= scroller.minY && $0.width > 20 })
        precondition(zip(footer, footer.dropFirst()).allSatisfy { $0.maxX < $1.minX })
        precondition(list.search.convert(list.search.bounds, to: nil).minY >= scroller.maxY)
    }
    checkLayout([agent, effort, more])
    func modelTitleX() -> CGFloat {
        who.view.layoutSubtreeIfNeeded()
        let index = list.checkRows.firstIndex { $0.title == models[1].name }!
        let cell = list.table.view(atColumn: 0, row: index, makeIfNecessary: true) as! NSTableCellView
        let title = cell.textField!
        return title.convert(title.bounds, to: list.table).minX
    }
    let unselectedX = modelTitleX()
    var finishes = 0
    who.finishSelection = { finishes += 1 }
    let oldEfforts = who.checkEfforts!
    list.checkActivate(models[1].name)
    precondition(finishes == 0 && source.store.chosenModel == models[1].selection && effort.title == "medium",
                 "选择新模型后保持面板，并立即使用新模型的档位")
    precondition(unselectedX < 30 && abs(modelTitleX() - unselectedX) < 1, "选中勾不应推移模型名")
    oldEfforts.performActionForItem(at: 0)
    precondition(finishes == 0 && source.store.nextTurn?.effectiveEffort == "medium", "旧强度菜单不可修改新模型")
    guard let levels = (effort as? NSPopUpButton)?.menu else { preconditionFailure("推理强度应能展开选项") }
    // AppKit asks the delegate for current choices when tracking starts. update() only validates existing items.
    levels.delegate?.menuNeedsUpdate?(levels)
    precondition(levels.items.dropFirst().map(\.title) == (models[1].reasoningEfforts ?? []) && levels.items[2].state == .on,
                 "重新打开强度菜单后，应显示当前模型的全部档位和选中项")
    levels.performActionForItem(at: 3)
    precondition(finishes == 1 && source.store.nextTurn?.effectiveEffort == "xhigh")
    refresh(source)
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-effort.png", directory: directory)
    list.checkActivate(models[2].name)
    precondition(finishes == 2 && !effort.isEnabled && who.checkEfforts == nil, "没有推理档位的模型应直接完成")
    list.checkActivate(models[0].name)
    precondition(finishes == 2 && effort.isEnabled)
    list.checkActivate(models[0].name)
    precondition(finishes == 3, "再次选择当前模型即可完成")
    list.checkActivate(L10n.text("代理默认"))
    precondition(source.store.chosenModel == nil)
    setCatalog(.ready([]))
    var following = source.store.nextTurn!
    following.hasCurrent = true
    let emptyTarget = ComposerEditingTarget(nextTurn: following, issue: nil, enabled: true, submitTitle: "保存",
                                             chooseRuntime: { _ in }, chooseModel: { _ in }, chooseEffort: { _ in }, choosePermissionMode: { _ in })
    bar.update(context: ComposerContext(tab: source, model: draft.model, editingTarget: emptyTarget), window: workspace)
    precondition(list.checkRows.first?.title == L10n.text("沿用当前") && list.checkRows.contains {
        $0.kind == .notice(retry: L10n.text("重新读取模型"))
    }, "沿用当前不是模型，目录为空时须提供重试")
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-empty.png", directory: directory)
    refresh(source)
    let failure = "原生模型目录连接失败，当前运行时版本不在兼容范围内。请选择对应版本的运行时类型。"
    setCatalog(.failed(failure))
    precondition(list.checkRows.contains { $0.title.contains(failure) })
    precondition(!list.checkRows.contains { $0.title == L10n.text("代理未提供可选模型。") })
    precondition(source.store.nextTurn?.canStart == true, "失败且无旧目录时仍允许发送")
    var turn = source.store.nextTurn!
    let mode = PermissionMode(id: "full-access", label: "完全访问", detail: "合成权限")
    turn.permissionModes = [mode]
    turn.permissionMode = mode
    let edit = ComposerEditingTarget(nextTurn: turn, issue: nil, enabled: true, submitTitle: "保存",
                                    chooseRuntime: { _ in }, chooseModel: { _ in }, chooseEffort: { _ in }, choosePermissionMode: { _ in })
    bar.update(context: ComposerContext(tab: source, model: draft.model, editingTarget: edit), window: workspace)
    let permission = composerCheckButton(in: who.view, id: "composer-permissions")!
    checkLayout([agent, effort, permission, more])
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-failure.png", directory: directory)
    refresh(source)
    who.view.layoutSubtreeIfNeeded()
    guard let retry = nativeCheckViews(list.table).compactMap({ $0 as? NSButton }).first(where: {
        $0.accessibilityLabel() == L10n.text("重新读取模型")
    }) else { preconditionFailure("缺少就地重试") }
    nativeCheckClick(retry)
    refresh(source)
    precondition(list.checkRows.contains { $0.title == L10n.text("代理示例模型") } && !list.checkRows.contains { $0.title.contains(failure) })
    setCatalog(.ready(models))
    who.view.layoutSubtreeIfNeeded()
    let first = list.checkRows.firstIndex { $0.title == models[0].name }!
    let firstCell = list.table.view(atColumn: 0, row: first, makeIfNecessary: true)!
    precondition(list.checkRows[first].detail.isEmpty && firstCell.toolTip?.contains("shared-check-0") == true &&
                 firstCell.accessibilityLabel()?.contains("shared-check-0") == true,
                 "唯一模型名只显示一行，完整 ID 应可悬停查看并由辅助技术读取")
    list.checkActivate(models[0].name)
    var duplicates = models
    duplicates[1].name = models[0].name
    setCatalog(.ready(duplicates))
    let disambiguated = list.checkRows.filter { $0.title == models[0].name }.map(\.detail)
    precondition(disambiguated.count == 2 && disambiguated[0].contains("shared-check-0") && disambiguated[1].contains("shared-check-1"),
                 "同名模型须直接显示各自的 ID")
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-duplicate.png", directory: directory)
    guard let checked = list.checkRows.firstIndex(where: { $0.checked && !$0.detail.isEmpty }),
          let cell = list.table.view(atColumn: 0, row: checked, makeIfNecessary: true),
          let mark = nativeCheckViews(cell).compactMap({ $0 as? NSTextField }).first(where: { $0.stringValue == "✓" }) else {
        preconditionFailure("同名模型应能辨认当前选择")
    }
    precondition(abs(mark.convert(mark.bounds, to: cell).midY - cell.bounds.midY) <= 1, "同名模型的勾选标记须在双行中央")
    setCatalog(.ready(models))
    list.checkActivate(L10n.text("代理默认"))
    list.checkSearch("no-such-choice")
    precondition(list.checkRows.count == 1 && !list.checkRows[0].selectable)
    list.checkSearch("shared-check")
    who.view.layoutSubtreeIfNeeded()
    let row = list.checkRows.firstIndex { $0.title == "合成目录模型 17" }!
    precondition(list.checkRows.count == models.count + 1 && list.checkRows[row].detail.contains("shared-check-17"),
                 "按模型 ID 搜索时，匹配的标识应直接可见")
    list.table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
    list.table.scrollRowToVisible(row)
    let initialY = list.table.rect(ofRow: row).minY - list.scroll.contentView.bounds.origin.y
    precondition(list.scroll.contentView.bounds.origin.y > 0, "合成模型列表应能滚动")
    func verifyAnchor() {
        let index = list.table.selectedRow
        precondition(list.query == "shared-check" && index >= 0 && list.checkRows[index].title == models[17].name)
        let y = list.table.rect(ofRow: index).minY - list.scroll.contentView.bounds.origin.y
        precondition(abs(y - initialY) < 1, "插入或移除目录消息后，选中模型在可视区域的位置不变")
    }
    setCatalog(.refreshing(models))
    precondition(source.store.nextTurn?.canStart == true)
    verifyAnchor()
    var refreshed = models
    refreshed[12].name = "合成目录模型 12（更新）"
    setCatalog(.ready(refreshed))
    verifyAnchor()
    precondition(list.checkRows.contains { $0.title == "合成目录模型 12（更新）" })
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-agent-model.png", directory: directory)
    setCatalog(.refreshFailed("合成读取失败", refreshed))
    precondition(source.store.nextTurn?.canStart == true)
    verifyAnchor()
    precondition(list.checkRows.contains { $0.title.contains("合成读取失败") })
    list.checkSearch("")

    let removed = models[17].selection
    workspace.composerContext(for: source).selectModel(removed)
    setCatalog(.refreshFailed("合成读取失败", models.filter { $0.selection != removed }))
    precondition(source.store.nextTurn?.canStart == true && source.store.chosenModelUnavailable == false)
    setCatalog(.ready(models.filter { $0.selection != removed }))
    precondition(source.store.nextTurn?.chosenModelUnavailable == true)
    precondition(list.checkRows.contains { $0.title == L10n.text("所选模型不可用，请重新选择。") })
    precondition(!list.checkRows.contains { $0.kind == .action },
                 "没有可启用的提供商或路由时不应显示启用操作")
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-deleted.png", directory: directory)

    let managedSelection = ModelSelection.managed(modelRecordKey: "sample-model")
    let managedModel = RuntimeModel(selection: managedSelection, name: L10n.text("通用模型（示例 AI 服务）"), reasoningEfforts: [])
    setCatalog(.ready(models + [managedModel]))
    workspace.composerContext(for: source).selectModel(managedSelection)
    let executionDevice = source.store.device
    guard let managedName = source.store.nextTurn?.modelName,
          let sampleProvider = executionDevice.providers.first else { preconditionFailure("缺少托管模型样本") }
    precondition(source.store.nextTurn?.chosenModelUnavailable == false)
    executionDevice.setProviderEnabled(sampleProvider, false)
    source.store.deviceChanged()
    refresh(source)
    precondition(source.store.nextTurn?.modelUnavailableReason == .providerDisabled,
                 "停用提供商后必须保留原选择并说明原因；实际 reason=\(String(describing: source.store.nextTurn?.modelUnavailableReason))")
    let disabledTitle = L10n.text("{value}（已停用）", managedName)
    precondition(list.checkRows.contains { $0.title == disabledTitle && !$0.selectable && $0.checked },
                 "已停用的原模型应在选择器原位标明，不能静默换成其他模型")
    let disabledReason = L10n.text("提供商「{0}」已停用，模型「{1}」不能用于新轮次", sampleProvider.name, managedName)
    precondition(list.checkRows.filter { $0.title == disabledReason || $0.detail == disabledReason }.count == 1,
                 "停用原因在选择器中只能出现一次")
    let enableTitle = L10n.text("启用提供商「{value}」", sampleProvider.name)
    guard let enableRow = list.checkRows.first(where: { $0.title == enableTitle }) else {
        preconditionFailure("停用模型提示缺少写明对象的启用提供商入口")
    }
    precondition(enableRow.kind == .action && enableRow.selectable,
                 "启用入口必须是可点文字操作，不能用含义不清的刷新图标")
    let disabledRoute = ModelRoute(recordKey: "disabled-route-check", name: "合成路由", members: [],
                                   strategy: .smart, weights: [:], sticky: nil, enabled: false)
    precondition(DisabledManagedObject.route(disabledRoute).enableTitle == L10n.text("启用模型路由「{value}」", disabledRoute.name),
                 "路由停用时的启用操作必须写明模型路由对象")
    captureExecutionPicker(who.view, in: chooserWindow, name: "execution-model-provider-disabled.png", directory: directory)
    list.checkActivate(enableTitle)
    source.store.deviceChanged()
    refresh(source)
    precondition(executionDevice.providers.first(where: { $0.id == sampleProvider.id })?.enabled == true &&
                 source.store.nextTurn?.chosenModelUnavailable == false,
                 "从选择器启用提供商后，原选择应直接恢复可用")

    workspace.composerContext(for: source).selectModel(nil)
    let previousRuntime = bar.checkScopedInput()!
    workspace.composerContext(for: source).selectNextTurnAgent("sample-review")
    precondition(previousRuntime() == nil, "代理改变后旧菜单不能继续写入")
    refresh(source)
    precondition(list.query.isEmpty && list.table.selectedRow == -1, "切换代理应舍弃旧搜索及选区")
    workspace.composerContext(for: source).selectNextTurnAgent(runtime)
    refresh(source)
    precondition(previousRuntime() == nil, "切回同一代理不会重启已失效的菜单动作")
    list.checkSearch("旧目标")
    let previousTab = bar.checkScopedInput()!
    guard let other = workspace.openNewConversationTab() else { preconditionFailure("无法建立第二个合成标签") }
    refresh(other)
    precondition(previousTab() == nil && list.query.isEmpty, "标签切换应该丢弃旧结果")
    list.checkSearch("旧分组")
    let previousGroup = bar.checkScopedInput()!
    workspace.split(.horizontal)
    refresh()
    precondition(previousGroup() == nil && list.query.isEmpty, "分组切换应该丢弃旧结果")
    workspace.selectTab(other.id)
    refresh(other)

    workspace.openInNewTab(local.address(of: "sample-1"))
    refresh()
    let location = who.options()?.more().item(withTitle: L10n.text("执行位置"))?.submenu?.items.first
    precondition(location?.subtitle?.contains("/Users/example/Projects/Sample") == true && whereTo.checkList.search.isHidden,
                 "已有会话应可从更多选项查看锁定的执行位置")
    precondition(!chooserWindow.isVisible)
    FileHandle.standardError.write(Data("PASS native execution pickers: model and effort in one visit, inline retry, quota menu, refresh preserves viewport; deleted models, and locations, agent, tab, group and device invalidation\n".utf8))
}

@MainActor private func captureExecutionPicker(_ view: NSView, in window: NSWindow, name: String, directory: URL?) {
    guard let directory else { return }
    precondition(!window.isVisible)
    view.layoutSubtreeIfNeeded()
    view.displayIfNeeded()
    guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { preconditionFailure("无法离屏绘制执行选择器") }
    view.cacheDisplay(in: view.bounds, to: bitmap)
    try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(name))
}

@MainActor private func mountExecutionPicker(_ controller: NSViewController, in window: NSWindow, size: NSSize) {
    window.appearance = NSAppearance(named: CommandLine.arguments.contains("--editor-check-dark") ? .darkAqua : .aqua)
    let view = controller.view
    view.frame = NSRect(origin: .zero, size: size)
    window.contentViewController = controller
    window.setContentSize(size)
    view.wantsLayer = true
    window.effectiveAppearance.performAsCurrentDrawingAppearance {
        view.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    }
}
#endif
