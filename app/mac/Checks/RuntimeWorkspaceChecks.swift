#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func runtimeWorkspaceChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    let env = ProcessInfo.processInfo.environment
    let evidence = URL(fileURLWithPath: env["VELUNE_CHECK_OUTPUT"]!, isDirectory: true)
    let fixture = URL(fileURLWithPath: env["VELUNE_CHECK_CAGE_FIXTURE"]!, isDirectory: true)
    let home = URL(fileURLWithPath: env["VELUNE_HOME"]!, isDirectory: true)
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    let device = DeviceStore(transport: transport)

    func note(_ message: String) {
        FileHandle.standardError.write(Data((message + "\n").utf8))
    }
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.03)) }
    func wait(_ label: String, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(20)
        while !condition(), Date() < deadline { settle() }
        precondition(condition(), "等待工作区检查超时：\(label)")
    }
    let ui = EnvironmentCheckUI.self
    func host(_ controller: NSViewController, width: CGFloat? = nil, height: CGFloat? = nil) -> (NSView, NSWindow) {
        ui.host(controller, width: width, height: height)
    }
    func capture(_ name: String, _ view: NSView) {
        settle()
        SettingsRedesignCheck.capture(view.window!, to: evidence, as: name)
    }
    func bind(_ envID: String, spec: RuntimeEnvironmentSpec) -> String {
        let runtime = AgentRuntime(id: envID, name: envID, spec: spec,
                                   environmentSettings: RuntimeEnvironmentSettings(proxy: nil, timezone: nil, locale: nil, computeProfile: nil),
                                   builtIn: false)
        _ = try! transport.catalogOperation(.write, source: "runtimeWorkspaceCheckSetup") {
            try $0.upsertAgentRuntime(runtime: runtime)
        }
        let harness = RuntimeInstance(enabled: true, id: envID + "-harness", name: envID, typeId: .claudeCode,
                                      gatewayId: "default", settings: ["binary": "/synthetic/claude", "agentDir": "/synthetic/history"])
        _ = try! transport.upsertHarness(harness, environment: EnvironmentConnectionID(envID), home: .existing(path: "/synthetic/home"), launch: nil)
        return harness.id
    }
    func catalog(_ runtimeID: String) -> RuntimeWorkspaceCatalog? {
        if case .available(let value) = device.runtimeWorkspaces.catalogs[runtimeID] { return value }
        return nil
    }
    func hostComposer(_ layout: ConversationWindowModel, _ tab: ConversationTab) -> NSWindow {
        let controller = makeConversationComposer(window: layout, tab: tab, input: layout.composer(for: tab))
        let frame = NSRect(x: 0, y: 0, width: 720, height: 160)
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentViewController = controller
        window.setContentSize(frame.size)
        controller.view.layoutSubtreeIfNeeded()
        return window
    }
    let cageID = "Synthetic Cage"
    let cageBinary = fixture.appendingPathComponent("cage").path
    let cageHarness = bind(cageID, spec: .claudeCageLocal(cageBinary: cageBinary,
                                                         managedHomeRoot: nil, remoteResourcesDirectory: "/synthetic/resources"))
    let sandboxID = "Synthetic Sandbox"
    let sandboxHarness = bind(sandboxID, spec: .cloudflareSandbox(endpointUrl: env["VELUNE_CHECK_SANDBOX_ENDPOINT"]!,
                                                                  sandboxId: "native-check", managedHomeRoot: nil,
                                                                  remoteResourcesDirectory: "/synthetic/resources"))
    device.start()
    wait("读取环境与 Harness") { device.enabledRuntimeInstances.count == 2 && device.executionEnvironments.contains { $0.id == cageID } }
    let cage = device.executionEnvironments.first { $0.id == cageID }!
    let cageSpec = try! transport.catalogOperation(.read, source: "runtimeWorkspaceCheckRead") {
        try $0.readAgentRuntime(runtimeId: cageID).runtime.spec
    }
    let sandbox = device.executionEnvironments.first { $0.id == sandboxID }!
    let layout = ConversationWindowModel(application: device, kind: .workspace)
    let tab = layout.openNewConversationTab(runtimeID: cageHarness)!
    wait("准备 Cage Composer") { layout.composerContext(for: tab).workspaceRuntime?.id == cageID }
    precondition(device.conversations.isEmpty && device.runtimeWorkspaces.catalogs.isEmpty)
    precondition(layout.composerContext(for: tab).workingDirectoryProjects.isEmpty)
    let composerWindow = hostComposer(layout, tab)
    let sourcePaths = ["source one", "source two"].map { fixture.appendingPathComponent($0).path }
    wait("Composer 首次读取零会话工作区") {
        layout.composerContext(for: tab).workingDirectoryProjects.contains {
            $0.name == "Existing Project" && $0.directories == sourcePaths
        }
    }
    let cageCatalog = catalog(cageID)!
    let existing = cageCatalog.workspaces.first!
    precondition(cageCatalog.capabilities.canList && cageCatalog.capabilities.canEdit && cageCatalog.capabilities.canRefresh)
    precondition(existing.exchangeMode == .hostMount && existing.roots.map(\.hostPath) == sourcePaths.map(Optional.some))
    precondition(existing.exchangeMode.workspaceTitle == "宿主机挂载")
    precondition(layout.composerContext(for: tab).workspaceProvisionModes == [.hostMount])
    let (cageSettings, settingsWindow) = host(
        EnvironmentSettingsController(store: device, initialSelection: cageID), width: 690, height: 525)
    func showsCageConnection() -> Bool {
        let labels = nativeCheckText(in: cageSettings)
        return labels.contains("程序路径") && labels.contains(cageBinary)
    }
    wait("Cage 同页显示已有工作区和连接") {
        ui.button(existing.name, in: cageSettings) != nil && showsCageConnection()
    }
    precondition(ui.button(existing.name, in: cageSettings) != nil && ui.button("runtime-workspace-add", in: cageSettings) != nil,
                 "Cage 应直接显示已有工作区")
    ui.click("runtime-workspace-reload", in: cageSettings)
    wait("设置读取 Cage 连接和工作区") {
        cageSettings.layoutSubtreeIfNeeded()
        return showsCageConnection()
            && catalog(cageID) != nil && ui.button(existing.name, in: cageSettings) != nil
            && ui.button("runtime-workspace-reload", in: cageSettings)?.isEnabled == true
    }
    capture("workspace-settings-cage", cageSettings)
    note("PASS Composer discovers Cage workspaces with zero conversations, both roots and the capability-driven HostMount action")

    func edit(_ presentation: WorkspaceProvisionPresentation, onSaved: @escaping (RuntimeWorkspace) -> Void)
        -> (NSView, NSWindow, RuntimeWorkspaceController) {
        let editor = RuntimeWorkspaceController(store: device, presentation: presentation, onSaved: onSaved)
        let (view, window) = host(editor)
        return (view, window, editor)
    }
    let fresh = fixture.appendingPathComponent("new").path
    let mount = WorkspaceProvisionPresentation(runtime: cage, modes: [.hostMount], initialMode: .hostMount)
    let mountTarget = ComposerWorkspaceProvisionTarget(presentation: mount, input: layout.composerContext(for: tab))
    var approvalRetry: ComposerWorkspaceProvisionTarget?
    layout.mountComposerWorkspace(paths: [fresh], for: mountTarget) { approvalRetry = $0 }
    precondition(device.runtimeWorkspaces.mutatingRuntimeIDs.contains(cageID))
    wait("Composer 收到授权要求") { approvalRetry != nil }
    let exactGuidance = "请在 Cage 完成工作区授权后重试"
    precondition(approvalRetry?.presentation.issue == .approval(exactGuidance) && tab.store.loadedConversationWorkingDirectory == nil)
    precondition(approvalRetry?.presentation.draft.hostPaths == [fresh] && approvalRetry?.presentation.draft.name == "")
    var mounted: RuntimeWorkspace?
    let (approvalView, approvalWindow, mountForm) = edit(approvalRetry!.presentation) { workspace in
        layout.selectProvisionedWorkspace(workspace, for: mountTarget)
        mounted = workspace
    }
    precondition(mounted == nil && mountForm.issueForCheck == .approval(exactGuidance))
    precondition(nativeCheckText(in: approvalView).contains(fresh))
    capture("workspace-cage-approval", approvalView)
    try! FileManager.default.removeItem(at: fixture.appendingPathComponent("approval"))
    ui.click("runtime-workspace-save", in: approvalView)
    wait("授权后同表单重试并选择根目录") { mounted != nil }
    precondition(tab.store.loadedConversationWorkingDirectory == fresh && tab.store.loadedConversationProject == nil)
    wait("供应后刷新目录与 cwd 建议") {
        catalog(cageID)?.workspaces.contains { $0.id == mounted?.id } == true &&
        layout.composerContext(for: tab).workingDirectoryProjects.contains { $0.name == "new" && $0.directories == [fresh] }
    }
    approvalWindow.contentView = nil
    note("PASS Composer HostMount approval opens a prefilled retry form with exact guidance and selects the root after retry")

    let silentPath = fixture.appendingPathComponent("silent mount").path
    let failureMarker = fixture.appendingPathComponent("failure")
    try! Data().write(to: failureMarker)
    var failureRetry: ComposerWorkspaceProvisionTarget?
    layout.mountComposerWorkspace(paths: [silentPath], for: mountTarget) { failureRetry = $0 }
    wait("Composer 收到挂载失败") { failureRetry != nil }
    let exactFailure = "Cage 未确认工作区操作完成"
    precondition(failureRetry?.presentation.issue == .failure(exactFailure))
    precondition(failureRetry?.presentation.draft.hostPaths == [silentPath] && tab.store.loadedConversationWorkingDirectory == fresh)
    let (failureView, failureWindow, failureForm) = edit(failureRetry!.presentation) { _ in
        preconditionFailure("打开失败表单时不能自动重试")
    }
    precondition(failureForm.issueForCheck == .failure(exactFailure))
    capture("workspace-cage-mount-failure", failureView)
    failureWindow.contentView = nil
    try! FileManager.default.removeItem(at: failureMarker)

    var completed = false
    layout.mountComposerWorkspace(paths: [silentPath], for: mountTarget) { retry in
        precondition(retry == nil, "挂载成功不应产生表单")
        precondition(tab.store.loadedConversationWorkingDirectory == silentPath)
        completed = true
    }
    precondition(!completed && device.runtimeWorkspaces.mutatingRuntimeIDs.contains(cageID))
    wait("Composer 直接选择挂载成功的目录") {
        completed && catalog(cageID)?.workspaces.contains { $0.roots.first?.runtimePath == silentPath } == true
    }
    note("PASS Composer HostMount success completes without a sheet and failure preserves exact text and paths")

    var updated: RuntimeWorkspace?
    let (editView, editWindow, editForm) = edit(WorkspaceProvisionPresentation(runtime: cage, editing: existing)) { updated = $0 }
    precondition(ui.field("显示名称（可选）", in: editView)?.stringValue == existing.name)
    precondition(sourcePaths.allSatisfy { nativeCheckText(in: editView).contains($0) })
    let editedRoots = [sourcePaths[0], fixture.appendingPathComponent("extra").path]
    editForm.hostFolderPicker = { _, selected in selected([editedRoots[1]]) }
    ui.enter("显示名称（可选）", "Edited Project", in: editView)
    guard let removeSecondRoot = ui.find(NSButton.self, in: editView, {
        $0.title == "移除" && $0.accessibilityLabel() == L10n.text("移除{value}", sourcePaths[1])
    }) else { preconditionFailure("移除操作应读出完整的第二个宿主目录") }
    removeSecondRoot.performClick(nil)
    ui.click("workspace-choose-host-paths", in: editView)
    ui.click("runtime-workspace-save", in: editView)
    wait("编辑多根挂载") { updated != nil }
    precondition(updated?.id == existing.id && updated?.name == "Edited Project" && updated?.roots.map(\.runtimePath) == editedRoots)
    editWindow.contentView = nil
    wait("编辑后刷新目录") { catalog(cageID)?.workspaces.contains { $0 == updated } == true }

    var refreshed = false
    device.runtimeWorkspaces.refresh(runtimeId: cageID, workspaceId: existing.id) { result in
        _ = try! result.get()
        refreshed = true
    }
    wait("刷新后发布新名称") {
        refreshed && catalog(cageID)?.workspaces.contains { $0.name == "Refreshed Project" } == true &&
        layout.composerContext(for: tab).workingDirectoryProjects.contains { $0.name == "Refreshed Project" && $0.directories == editedRoots }
    }
    let refreshedMount = catalog(cageID)!.workspaces.first { $0.id == existing.id }!
    let removal = RuntimeWorkspaceRemoval(workspace: refreshedMount, capabilities: cageCatalog.capabilities)!
    precondition(removal.action == "解除绑定" && removal.message == "仅解除运行环境中的目录绑定／共享，不会删除宿主机文件或历史会话。")
    var destructive = refreshedMount
    destructive.removeEffect = .deleteRuntimeFiles
    precondition(RuntimeWorkspaceRemoval(workspace: destructive, capabilities: cageCatalog.capabilities)?.message == "此操作会删除工作区在运行环境中的文件。")
    device.runtimeWorkspaces.remove(runtimeId: cageID, workspaceId: removal.workspaceID) { _ = try! $0.get() }
    wait("解绑后更新设置与 Composer") {
        Set(catalog(cageID)?.workspaces.map(\.id) ?? []) == [mounted!.id, silentPath] &&
        !layout.composerContext(for: tab).workingDirectoryProjects.contains { $0.name == "Refreshed Project" }
    }
    for path in sourcePaths {
        precondition(try! String(contentsOfFile: path + "/source.txt", encoding: .utf8) == "keep this file\n")
    }
    note("PASS mapped workspace edit preserves ID, refresh republishes roots and name, and confirmed unbind removes suggestions while host files survive")

    let failure = Failure(message: "暂时无法读取工作区，请检查 Cage 连接", code: "unavailable",
                          phase: "remote", currentRevision: nil, failureClass: .unavailable)
    let listFailure = BindingError.Diagnostic(detail: failure.message, code: failure.code, phase: failure.phase,
                                              operationId: "", requestId: nil, failureClass: .unavailable,
                                              userFacing: failureUserFacing(failure: failure))
    device.runtimeWorkspaces.listFailureForCheck(runtimeId: cageID, failure: listFailure)
    wait("目录读失败保留上次工作区") {
        if case .failed(_, let previous) = device.runtimeWorkspaces.catalogs[cageID] {
            return previous?.capabilities.provisionModes == [.hostMount] && previous?.workspaces.count == 2
        }
        return false
    }
    wait("刷新失败后保留缓存目录和添加入口，刷新变为重试") {
        ui.button("runtime-workspace-reload", in: cageSettings)?.title == "重试"
            && ui.button("runtime-workspace-add", in: cageSettings)?.isEnabled == true
            && ui.button(mounted!.name, in: cageSettings) != nil
    }
    capture("workspace-settings-read-failure", cageSettings)
    precondition(device.runtimeWorkspaces.catalogs[cageID]?.settingsProvisionModes(for: nil) == [.hostMount])
    ui.click("runtime-workspace-reload", in: cageSettings)
    wait("设置重试恢复列表") { catalog(cageID)?.workspaces.count == 2 }
    note("PASS failed catalog read retains workspace rows and Add, and a forced retry reloads the catalog")

    let sandboxTab = layout.openNewConversationTab(runtimeID: sandboxHarness)!
    wait("准备 Sandbox Composer") { layout.composerContext(for: sandboxTab).workspaceRuntime?.id == sandboxID }
    let sandboxWindow = hostComposer(layout, sandboxTab)
    wait("读取 Sandbox 工作区") { catalog(sandboxID)?.workspaces.first?.roots.first?.runtimePath == "/workspace/existing project" }
    let sandboxModes = layout.composerContext(for: sandboxTab).workspaceProvisionModes
    precondition(Set(sandboxModes) == [.createDirectory, .gitClone] && sandboxModes.count == 2)
    precondition(!catalog(sandboxID)!.capabilities.canRemove)
    for mode in [WorkspaceProvisionMode.createDirectory, .gitClone] {
        let presentation = WorkspaceProvisionPresentation(runtime: sandbox, modes: sandboxModes, initialMode: mode)
        let target = ComposerWorkspaceProvisionTarget(presentation: presentation, input: layout.composerContext(for: sandboxTab))
        var saved: RuntimeWorkspace?
        let (view, window, _) = edit(presentation) { workspace in
            layout.selectProvisionedWorkspace(workspace, for: target)
            saved = workspace
        }
        let path = mode == .createDirectory ? "/workspace/new project" : "/workspace/checkout"
        ui.enter("workspace-runtime-path", path, in: view)
        if mode == .gitClone {
            ui.enter("workspace-git-url", "https://example.invalid/team/repo.git", in: view)
            ui.enter("workspace-git-ref", "release/v1", in: view)
            capture("workspace-sandbox-clone", view)
        }
        ui.click("runtime-workspace-save", in: view)
        wait("提交 \(mode)") { saved != nil }
        precondition(saved?.roots.first?.runtimePath == path && sandboxTab.store.loadedConversationWorkingDirectory == path)
        precondition(saved?.exchangeMode == (mode == .createDirectory ? .cloudManaged : .gitClone))
        wait("\(mode) 加入 cwd 建议") {
            catalog(sandboxID)?.workspaces.contains { $0.roots.contains { $0.runtimePath == path } } == true &&
            layout.composerContext(for: sandboxTab).workingDirectoryProjects.contains { $0.directories == [path] }
        }
        window.contentView = nil
    }
    note("PASS Sandbox CreateDirectory and GitClone use only supported fields and select the returned runtime root immediately")

    let firstRead = DeviceStore(transport: transport)
    firstRead.applyCatalog(try! transport.executionCatalog())
    firstRead.runtimeWorkspaces.listFailureForCheck(runtimeId: cageID, failure: listFailure)
    wait("首次读取失败没有缓存能力") {
        if case .failed(_, nil) = firstRead.runtimeWorkspaces.catalogs[cageID] { return true }
        return false
    }
    let fallback = EnvironmentSettingsController(store: firstRead, initialSelection: cageID)
    let (fallbackView, fallbackWindow) = host(fallback, width: 690, height: 525)
    wait("首次读取失败时仍可添加工作区") {
        ui.button("runtime-workspace-reload", in: fallbackView)?.title == "重试" &&
            ui.button("runtime-workspace-add", in: fallbackView)?.isEnabled == true
    }
    capture("workspace-settings-first-read-failure", fallbackView)
    precondition(firstRead.runtimeWorkspaces.catalogs[cageID]?.settingsProvisionModes(for: cageSpec) == [.hostMount])
    note("PASS failed first catalog read still offers Add with the configured Cage connection's default mode")

    firstRead.connected(epoch: 1)
    wait("重连后自动恢复当前环境已请求的目录") {
        firstRead.runtimeWorkspaces.catalogs[cageID]?.catalog != nil &&
            ui.button(mounted!.name, in: fallbackView) != nil && ui.button("runtime-workspace-reload", in: fallbackView)?.title == "刷新"
    }
    fallback.select(sandboxID)
    wait("切换后自动读取当前环境且不显示上一环境的目录") {
        ui.button("runtime-workspace-reload", in: fallbackView)?.isEnabled == true
            && firstRead.runtimeWorkspaces.catalogs[sandboxID]?.catalog != nil && ui.button(mounted!.name, in: fallbackView) == nil
    }
    firstRead.runtimeWorkspaces.listFailureForCheck(runtimeId: cageID, failure: listFailure)
    precondition(firstRead.runtimeWorkspaces.catalogs[cageID]?.isLoading == true)
    firstRead.connected(epoch: 2)
    @MainActor final class ReadQueueDrain { var isComplete = false }
    let drain = ReadQueueDrain()
    firstRead.performOnQueue {
        DispatchQueue.main.async { drain.isComplete = true }
    }
    wait("重连前提交的工作区读取返回") { drain.isComplete }
    precondition(firstRead.runtimeWorkspaces.catalogs[cageID] == nil)
    note("PASS environment reconnect restores the selected environment and switching refreshes the correct inventory")
    note("PASS a read queued before reconnect cannot publish into the new connection's workspace inventory")

    let mutations = try! String(contentsOf: fixture.appendingPathComponent("mutations"), encoding: .utf8)
    precondition(mutations == String(repeating: "project.save\n", count: 5) + "project.refresh\nproject.remove\n")

    var logicalCatalog: WorkspaceCatalog?
    Task { logicalCatalog = try! await device.listWorkspaces() }
    wait("读取逻辑工作区目录") { logicalCatalog != nil }
    let local = device.executionEnvironments.first { $0.kind == .local }!
    precondition(device.agentSummaries.allSatisfy {
        if case .bound(let id, _) = $0.runtimeBinding { return id != local.id }
        return true
    })
    let manager = LogicalWorkspacesController(store: device, catalog: logicalCatalog!, initialRuntimeID: local.id)
    var route: NSViewController?
    manager.presentForCheck = { controller, _ in route = controller }
    let (managerView, managerWindow) = host(manager)

    ui.click("logical-workspace-create", in: managerView)
    let (logicalEditor, logicalEditorWindow) = host(route as! LogicalWorkspaceEditorController)
    ui.enter("logical-workspace-name", "示例项目", in: logicalEditor)
    ui.enter("默认分支", "main", in: logicalEditor)
    ui.enter("仓库地址", "https://example.invalid/team/repo.git", in: logicalEditor)
    ui.enterMultiline("logical-workspace-description", "在沙箱开发，在本机验证。", in: logicalEditor)
    capture("logical-workspace-create", logicalEditor)
    ui.click("logical-workspace-save", in: logicalEditor)
    wait("新工作区出现在管理器") { manager.selected?.name == "示例项目" }
    let logicalID = manager.selected!.id
    logicalEditorWindow.contentView = nil

    func attachmentForm() -> (NSView, NSWindow, WorkspaceProjectionAttachmentController) {
        ui.click("logical-workspace-attach", in: managerView)
        let controller = route as! WorkspaceProjectionAttachmentController
        let (view, window) = host(controller)
        return (view, window, controller)
    }

    let localRoot = home.resolvingSymlinksInPath().appendingPathComponent("Mac source").path
    let (localAttachment, localAttachmentWindow, localForm) = attachmentForm()
    wait("Local 提供创建目录") { localForm.modes.contains(.createDirectory) }
    ui.select("workspace-attach-method", "新建并绑定", in: localAttachment)
    ui.enter("workspace-runtime-path", localRoot, in: localAttachment)
    capture("logical-workspace-attach-local", localAttachment)
    ui.click("workspace-attach-save", in: localAttachment)
    wait("管理器收到 Local 投影") { manager.selected?.projections.count == 1 }
    localAttachmentWindow.contentView = nil

    let (sandboxAttachment, sandboxAttachmentWindow, sandboxForm) = attachmentForm()
    ui.select("workspace-attach-runtime", sandbox.name, in: sandboxAttachment)
    wait("Sandbox 列出已有工作区") { sandboxForm.candidates.contains { $0.roots.first?.runtimePath == "/workspace/checkout" } }
    settle()
    let checkout = sandboxForm.candidates.first { $0.roots.first?.runtimePath == "/workspace/checkout" }!
    ui.select("workspace-attach-existing", checkout.name + "（/workspace/checkout）", in: sandboxAttachment)
    ui.enter("分支覆盖", "release/v1", in: sandboxAttachment)
    ui.click("workspace-attach-read-only", in: sandboxAttachment)
    capture("logical-workspace-attach-sandbox", sandboxAttachment)
    ui.click("workspace-attach-save", in: sandboxAttachment)
    wait("管理器显示两个运行环境投影") { manager.selected?.projections.count == 2 || sandboxForm.issue != nil }
    precondition(sandboxForm.issue == nil, sandboxForm.issue?.message ?? "")
    sandboxAttachmentWindow.contentView = nil
    let projections = manager.selected!.projections
    let localProjection = projections.first { $0.runtimeId == local.id }!
    let sandboxProjection = projections.first { $0.runtimeId == sandboxID }!
    precondition(localProjection.instanceLifecycle == .persistentHost && localProjection.storageCapability == .persistentHostDisk)
    precondition(localProjection.roots.first?.runtimePath == localRoot && FileManager.default.fileExists(atPath: localRoot))
    precondition(sandboxProjection.instanceLifecycle == .onDemandSandbox && sandboxProjection.storageCapability == .ephemeralDisk)
    precondition(sandboxProjection.branch == "release/v1" && sandboxProjection.readOnly)
    let details = nativeCheckControl(managerView, "projection-settings-\(localProjection.projectionId)", as: DisclosureRow.self)!
    func showsProjectionValue(_ value: String) -> Bool {
        nativeCheckViews(managerView).contains { ($0 as? NSTextField)?.stringValue == value && !$0.isHiddenOrHasHiddenAncestor }
    }
    precondition(!details.isAccessibilityExpanded() && showsProjectionValue("重建环境时，临时文件可能丢失") && !showsProjectionValue("主机磁盘"),
                 "收起常规运行参数时仍需展示临时存储风险")
    capture("logical-workspace-projections", managerView)
    details.performClick(nil)
    capture("logical-workspace-storage", managerView)
    precondition(showsProjectionValue("主机磁盘"))
    note("PASS logical workspace editor creates and selects a workspace, provisions a zero-Harness Local projection and attaches an existing Sandbox projection")

    let (cageAttachment, cageAttachmentWindow, cageForm) = attachmentForm()
    ui.select("workspace-attach-runtime", cage.name, in: cageAttachment)
    wait("Cage 提供宿主挂载") { catalog(cageID) != nil && cageForm.modes == [.hostMount] }
    settle()
    cageForm.hostFolderPicker = { _, selected in selected([localRoot]) }
    ui.select("workspace-attach-method", "新建并绑定", in: cageAttachment)
    ui.click("workspace-choose-host-paths", in: cageAttachment)
    precondition(nativeCheckText(in: cageAttachment).contains(localRoot))
    FileManager.default.createFile(atPath: fixture.appendingPathComponent("approval").path, contents: nil)
    ui.click("workspace-attach-save", in: cageAttachment)
    wait("显示 Cage 授权详情") { cageForm.issue != nil }
    precondition(cageForm.issue == .approval(exactGuidance), cageForm.issue?.message ?? "")
    precondition(manager.selected?.projections.count == 2)
    capture("logical-workspace-attach-approval", cageAttachment)
    try! FileManager.default.removeItem(at: fixture.appendingPathComponent("approval"))
    cageAttachmentWindow.contentView = nil
    note("PASS projection attachment preserves the form and reports Cage approval detail from the core")

    ui.click("logical-workspace-command-" + localProjection.projectionId, in: managerView)
    let command = route as! RuntimeCommandController
    let (commandView, commandWindow) = host(command)
    let literalArgument = "one argument ; $HOME"
    let arguments = ["-c", "sleep 0.2; printf '%s\\n' \"$1\"; printf 'diagnostic\\n' >&2", "workspace-check", literalArgument]
    ui.enter("runtime-command-program", "/bin/sh", in: commandView)
    for (index, value) in arguments.enumerated() {
        ui.click("runtime-command-add-argument", in: commandView)
        ui.enter("runtime-command-argument-\(index)", value, in: commandView)
    }
    let request = command.request!
    precondition(request.workspaceId == logicalID && request.runtimeId == local.id && request.runtimePath == localRoot)
    precondition(request.argv == ["/bin/sh"] + arguments && request.timeoutMs == 60_000)
    capture("runtime-command-input", commandView)
    ui.click("runtime-command-run", in: commandView)
    precondition(command.running)
    wait("真实 Local 命令返回结果") { command.result != nil && !command.running }
    let result = command.result!
    precondition(result.exitCode == 0 && !result.timedOut && !result.truncated && result.resolvedCwd == localRoot)
    precondition(result.stdout == literalArgument + "\n" && result.stderr == "diagnostic\n")
    precondition(ui.find(NSTextView.self, in: commandView) { $0.accessibilityIdentifier() == "runtime-command-stdout" }?.string == result.stdout)
    precondition(ui.find(NSTextView.self, in: commandView) { $0.accessibilityIdentifier() == "runtime-command-stderr" }?.string == result.stderr)
    capture("runtime-command-result", commandView)
    note("PASS zero-Harness Local runs a real child process with exact argv and renders exit code 0, stdout, stderr and the resolved projection root")

    let (existingCageView, existingCageWindow, existingCageForm) = attachmentForm()
    ui.select("workspace-attach-runtime", cage.name, in: existingCageView)
    wait("读取可解除绑定的 Cage 工作区") { existingCageForm.candidates.contains { $0.id == mounted!.id && $0.canRemove } }
    settle()
    ui.select("workspace-attach-existing", mounted!.name + "（" + mounted!.roots[0].runtimePath + "）", in: existingCageView)
    ui.click("workspace-attach-save", in: existingCageView)
    wait("绑定可解除的 Cage 投影") { manager.selected?.projections.contains { $0.runtimeId == cageID } == true }
    existingCageWindow.contentView = nil
    let cageProjection = manager.selected!.projections.first { $0.runtimeId == cageID }!
    ui.click("logical-workspace-detach-" + cageProjection.projectionId, in: managerView)
    let detach = route as! WorkspaceProjectionDetachController
    let (detachView, detachWindow) = host(detach)
    wait("解除投影前读取文件影响") { detach.removal?.action == "解除绑定" && ui.button("workspace-detach-remove-runtime", in: detachView) != nil }
    precondition(ui.button("workspace-detach-remove-runtime", in: detachView)?.state == .off)
    capture("logical-workspace-detach", detachView)
    ui.click("workspace-detach-confirm", in: detachView)
    wait("默认解除投影保留底层工作区") { manager.selected?.projections.map(\.runtimeId) == [local.id, sandboxID] }
    precondition(try! String(contentsOfFile: fresh + "/source.txt", encoding: .utf8) == "keep this file\n")
    precondition(catalog(cageID)?.workspaces.contains { $0.id == cageProjection.runtimeWorkspaceId } == true)
    note("PASS Cage projection detach offers an unchecked removal option with file impact and preserves the underlying workspace and host file by default")

    let rebound = AgentRuntime(id: sandboxID, name: sandbox.name,
                               spec: .cloudflareSandbox(endpointUrl: env["VELUNE_CHECK_REBOUND_SANDBOX_ENDPOINT"]!,
                                                        sandboxId: "native-check", managedHomeRoot: nil, remoteResourcesDirectory: "/synthetic/resources"),
                               environmentSettings: RuntimeEnvironmentSettings(proxy: nil, timezone: nil, locale: nil, computeProfile: nil),
                               builtIn: false)
    _ = try! transport.catalogOperation(.write, source: "runtimeWorkspaceCheckRebind") {
        try $0.upsertAgentRuntime(runtime: rebound)
    }
    logicalCatalog = nil
    Task { logicalCatalog = try! await device.listWorkspaces() }
    wait("重绑后重新读取逻辑工作区") { logicalCatalog != nil }
    let reboundManager = LogicalWorkspacesController(store: device, catalog: logicalCatalog!, initialRuntimeID: local.id)
    reboundManager.presentForCheck = { controller, _ in route = controller }
    let (reboundView, reboundWindow) = host(reboundManager)
    precondition(nativeCheckText(in: reboundView).contains { $0.contains("待重连") })
    precondition(ui.button("logical-workspace-command-" + sandboxProjection.projectionId, in: reboundView)?.isEnabled == false)
    ui.click("logical-workspace-reconnect-" + sandboxProjection.projectionId, in: reboundView)
    let reconnectForm = route as! WorkspaceProjectionAttachmentController
    let (reconnectView, reconnectWindow) = host(reconnectForm)
    let checkoutTitle = checkout.name + "（/workspace/checkout）"
    wait("重新连接展示当前目标的候选工作区") {
        guard reconnectForm.candidates.contains(where: { $0.id == checkout.id }),
              let picker = ui.popup("workspace-attach-existing", in: reconnectView) else { return false }
        return picker.isEnabled && picker.itemTitles.contains(checkoutTitle)
    }
    precondition(ui.button("workspace-attach-save", in: reconnectView)?.isEnabled == false)
    ui.select("workspace-attach-existing", checkoutTitle, in: reconnectView)
    ui.click("workspace-attach-save", in: reconnectView)
    wait("显式重连后命令入口恢复") {
        reboundManager.selected?.projections.contains { $0.runtimeId == sandboxID && $0.runtimeAvailable } == true
    }
    let reconnected = reboundManager.selected!.projections.first { $0.runtimeId == sandboxID }!
    precondition(reconnected.projectionId != sandboxProjection.projectionId && reconnected.branch == "release/v1" && reconnected.readOnly)
    precondition(ui.button("logical-workspace-command-" + reconnected.projectionId, in: reboundView)?.isEnabled == true)
    precondition(!reboundWindow.isVisible && !reconnectWindow.isVisible)
    note("PASS rebound projection shows reconnect required, disables Run, and restores Run after selecting the current target workspace")

    for window in [managerWindow, logicalEditorWindow, localAttachmentWindow, sandboxAttachmentWindow,
                   cageAttachmentWindow, commandWindow, existingCageWindow, detachWindow] {
        precondition(!window.isVisible && !window.isKeyWindow)
    }
    for window in [composerWindow, settingsWindow, sandboxWindow, fallbackWindow] {
        precondition(!window.isVisible && !window.isKeyWindow)
    }
    precondition(!NSApp.isActive && NSApp.activationPolicy() == .prohibited)
    exit(0)
}
#endif
