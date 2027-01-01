#if VELUNE_DEV_CHECKS
import AppKit
import os
import VeluneBindings
import VeluneTranscriptModel

@MainActor func cohubUIChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    if CommandLine.arguments.contains("--cohub-registration-only") {
        cohubRegistrationCheck()
        exit(0)
    }
    guard let path = ProcessInfo.processInfo.environment["VELUNE_EXPERIENCE_CHECK_HOME"] else {
        fatalError("Cohub 界面检查需要专用合成目录")
    }
    let home = URL(fileURLWithPath: path, isDirectory: true).appendingPathComponent("cohub-ui")
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    let runtime = RuntimeInstance(enabled: true, id: "synthetic-cohub", name: "Cohub 验收", typeId: .cohub, gatewayId: "default",
                                  settings: ["binary": "/synthetic/cohub", "nodeBinary": "/synthetic/node"])
    let inherit = RuntimeExecution(transport: .local, home: .inherit, remoteResourcesDirectory: nil)
    let managed = RuntimeExecution(transport: .local, home: .managed(remoteRoot: nil), remoteResourcesDirectory: nil)
    var managedRuntime = runtime
    managedRuntime.id = "synthetic-cohub-managed"
    managedRuntime.name = "Cohub 独立账号"
    _ = try! transport.upsertRuntime(runtime, execution: inherit)
    _ = try! transport.upsertRuntime(managedRuntime, execution: managed)
    let device = DeviceStore(transport: transport)
    device.start()
    waitForCohubCheck("读取运行时配置") { !device.isLoading && device.agentSummaries.contains { $0.id == managedRuntime.id } }
    if CommandLine.arguments.contains("--cohub-composer-only") {
        checkCohubFirstTurnIdentity(runtime: runtime.id)
        checkCohubConversationActions(device: device, runtime: runtime.id)
        checkCohubModelCatalog(transport: transport, runtime: runtime.id)
        checkCohubAtCompletion(transport: transport, cohubRuntimeID: runtime.id)
        checkCohubForkOrigin()
        exit(0)
    }

    DeviceStore.checkSettingsRequests(home: home)
    let advanced = Set(["apiBaseUrl", "webBaseUrl", "wsUrl", "authIssuer", "authClientId", "authResource", "authScope"])
    var opened: [URL] = []
    func editor(_ instance: RuntimeInstance, page: RuntimeEditorController.Page = .account) -> (NSWindow, RuntimeEditorController) {
        let form = RuntimeEditorController(store: device, instance: instance, page: page, openVerification: { opened.append($0) })
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 590, height: RuntimeEditorController.sheetHeight),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentViewController = form
        form.view.layoutSubtreeIfNeeded()
        waitForCohubCheck("读取编辑器的 HOME 和登录状态") {
            form.draft.executionReady && (page != .account || nativeCheckButton(form.view, "重新检查")?.isEnabled == true)
        }
        precondition(nativeCheckControl(form.view, "binary", as: NSTextField.self) == nil,
                     "编辑 Cohub 时不显示旧 CLI 字段")
        return (window, form)
    }

    func visibleFields(_ editor: RuntimeEditorController) -> Set<String> {
        Set(nativeCheckViews(editor.view).compactMap { view in
            guard view is NSControl, !view.isHiddenOrHasHiddenAncestor else { return nil }
            return view.accessibilityIdentifier()
        })
    }

    let (inheritedWindow, inheritedForm) = editor(runtime)
    precondition(inheritedForm.draft.binding == .bound(runtimeId: "local", home: .inherit))
    let (directoriesWindow, directories) = editor(runtime, page: .directories)
    precondition(visibleFields(directories).contains("agentDir"))
    directoriesWindow.close()
    let (programWindow, program) = editor(runtime, page: .program)
    precondition(advanced.isDisjoint(with: visibleFields(program)))
    let disclosure = nativeCheckButton(program.view, "自托管端点与 OIDC")
    nativeCheckClick(disclosure)
    precondition(visibleFields(program).intersection(advanced) == advanced)
    nativeCheckEdit(nativeCheckControl(program.view, "authScope", as: NSTextField.self), value: "synthetic")
    nativeCheckClick(disclosure)
    precondition(advanced.isDisjoint(with: visibleFields(program)) && program.draft.settings["authScope"] == "synthetic")
    precondition(program.draft.runtimeAuthConfigurationChanged)
    programWindow.close()
    inheritedForm.auth?.status = RuntimeAuthenticationStatus(runtimeId: runtime.id, authenticated: true, canLogout: true,
        accountLabel: "验收账号 (@synthetic)", userId: "synthetic", apiBaseUrl: "https://api.cohub.live", detail: nil)
    precondition(nativeCheckButton(inheritedForm.view, "退出登录")?.isEnabled == true)

    let (managedWindow, managedForm) = editor(managedRuntime)
    let (managedDirectoriesWindow, managedDirectories) = editor(managedRuntime, page: .directories)
    precondition(managedDirectories.draft.binding == .bound(runtimeId: "local", home: .managed) && !visibleFields(managedDirectories).contains("agentDir"))
    managedDirectoriesWindow.close()
    let auth = managedForm.auth!
    nativeCheckScrollableForm(managedForm)
    auth.status = RuntimeAuthenticationStatus(runtimeId: managedRuntime.id, authenticated: false, canLogout: false,
        accountLabel: nil, userId: nil, apiBaseUrl: "https://api.cohub.live", detail: nil)
    precondition(nativeCheckButton(managedForm.view, "退出登录") == nil &&
                 nativeCheckButton(managedForm.view, "登录 Cohub")?.isEnabled == true)
    var progress = RuntimeAuthenticationProgress(runtimeId: managedRuntime.id, completed: false, authenticated: false,
        accountLabel: nil, userId: nil, userCode: nil, verificationUri: nil, verificationUriComplete: nil,
        instructions: nil, pollIntervalSeconds: 1, expiresAtUnixMs: nil, message: nil)
    auth.present(progress)
    precondition(opened.isEmpty && nativeCheckButton(managedForm.view, "登录 Cohub") == nil &&
                 nativeCheckButton(managedForm.view, "取消登录") != nil, "授权期间只应显示当前步骤的操作")
    progress.userCode = "TEST-CODE"
    progress.verificationUri = "https://example.invalid/device"
    progress.verificationUriComplete = ""
    auth.present(progress)
    precondition(nativeCheckText(in: managedForm.view).contains("TEST-CODE"))
    precondition(opened.map(\.absoluteString) == ["https://example.invalid/device"])
    if let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"], let view = managedWindow.contentView {
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        view.layoutSubtreeIfNeeded()
        func scrollView(_ view: NSView) -> NSScrollView? {
            (view as? NSScrollView) ?? view.subviews.lazy.compactMap(scrollView).first
        }
        if let scroll = scrollView(view), let document = scroll.documentView {
            let clip = scroll.contentView
            let bottom = document.isFlipped ? max(0, document.frame.height - clip.bounds.height) : 0
            clip.scroll(to: NSPoint(x: clip.bounds.minX, y: bottom))
            scroll.reflectScrolledClipView(clip)
            view.layoutSubtreeIfNeeded()
        }
        if let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) {
            view.cacheDisplay(in: view.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(
                to: URL(fileURLWithPath: output, isDirectory: true).appendingPathComponent("cohub-device-flow.png"))
        }
    }
    progress.verificationUri = nil
    progress.verificationUriComplete = nil
    auth.present(progress)
    progress.verificationUriComplete = "https://example.invalid/device?code=TEST-CODE"
    auth.present(progress)
    precondition(opened.count == 1, "轮询中的链接变化不能重复打开浏览器")
    nativeCheckClick(nativeCheckButton(managedForm.view, "取消登录"))
    precondition(auth.progress == nil && opened.count == 1)
    waitForCohubCheck("取消登录后恢复操作") { nativeCheckButton(managedForm.view, "登录 Cohub")?.isEnabled == true }
    precondition(nativeCheckButton(managedForm.view, "退出登录") == nil)
    precondition(!inheritedWindow.isVisible && !managedWindow.isVisible && !NSApp.isActive)
    print("PASS Cohub RuntimeEditor: disclosure, advanced fields, canLogout, Managed HOME, userCode, one late URL, cancel")

    let setup = RuntimeEditorController(store: device, instance: nil, startingEnvironmentID: "local",
                                        startingType: .cohub, continuesWithAuthentication: true,
                                        openVerification: { opened.append($0) })
    let setupWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 590, height: 460), styleMask: [.borderless],
                               backing: .buffered, defer: false)
    setupWindow.contentViewController = setup
    waitForCohubCheck("初次配置 Cohub 使用预选的本机环境") {
        setup.selectedEnvironmentID == "local" && setup.draft.executionReady && !setup.executableDiscoveryRunning
    }
    let setupName = nativeCheckViews(setup.view).compactMap { $0 as? NSTextField }.first { $0.accessibilityLabel() == "名称" }
    nativeCheckEdit(setupName, value: "新 Cohub 账号")
    precondition(nativeCheckControl(setup.view, "binary", as: NSTextField.self) == nil,
                 "新增 Cohub 时只需填写 Node 路径")
    nativeCheckEdit(nativeCheckControl(setup.view, "nodeBinary", as: NSTextField.self), value: "/synthetic/setup-node")
    nativeCheckClick(nativeCheckControl(setup.view, "runtime-editor-save", as: NSButton.self))
    waitForCohubCheck("保存后显示共享的账号登录步骤") {
        guard let account = setup.auth else { return false }
        return device.runtimeInstances.contains { $0.id == account.runtimeID && $0.name == "新 Cohub 账号" } &&
            nativeCheckButton(setup.view, "稍后设置")?.isEnabled == true
    }
    var finishedSetup = false
    setup.onDismiss = { finishedSetup = true }
    nativeCheckClick(nativeCheckButton(setup.view, "稍后设置"))
    precondition(finishedSetup && !setupWindow.isVisible && opened.count == 1)
    setupWindow.contentViewController = nil
    print("PASS Cohub 初次配置保存后进入同一账号授权流程，并可稍后设置")
    if CommandLine.arguments.contains("--cohub-sdk-settings-only") { exit(0) }

    checkCohubFirstTurnIdentity(runtime: runtime.id)
    checkCohubConversationActions(device: device, runtime: runtime.id)
    checkCohubModelCatalog(transport: transport, runtime: runtime.id)
    checkHarnessImportWizard(home: home.appendingPathComponent("import-wizard"))
    checkCohubAtCompletion(transport: transport, cohubRuntimeID: runtime.id)
    checkCohubForkOrigin()
    exit(0)
}

@MainActor private func cohubRegistrationCheck() {
    let env = ProcessInfo.processInfo.environment
    let home = URL(fileURLWithPath: env["VELUNE_EXPERIENCE_CHECK_HOME"]!, isDirectory: true)
    let resources = URL(fileURLWithPath: env["VELUNE_CHECK_REGISTRATION_RESOURCES"]!, isDirectory: true)
    let transport = Transport(stateDirectory: home.appendingPathComponent("registration"), resourcesDirectory: resources)
    let instance = "synthetic-cohub"
    let first = "\(instance)#claude@registration-r1"
    let current = "\(instance)#claude@registration-r2"
    let other = "\(instance)#claude@registration-r3"
    let agent = RuntimeInstance(enabled: true, id: instance, name: "Cohub 10", typeId: .cohub, gatewayId: "default",
                                settings: ["binary": "/synthetic/cohub", "nodeBinary": env["VELUNE_CHECK_REGISTRATION_NODE"]!])
    _ = try! transport.upsertRuntime(agent, execution: .init(transport: .local, home: .managed(remoteRoot: nil), remoteResourcesDirectory: nil))
    _ = try! transport.list()
    for registration in ["registration-r1", "registration-r2", "registration-r3"] {
        try! transport.catalogOperation(.write, source: "registration-fixture") { application in
            let choices = try application.discoverAgentHarnesses(runtimeId: "\(instance)@\(registration)")
            _ = try application.upsertAgentHarness(harness: choices[0].harness)
        }
    }
    let device = DeviceStore(transport: transport)
    device.start()
    waitForCohubCheck("读取 Cohub 代理和输入目录") {
        device.composerInputs.ownerID != nil && device.composerInputs.state != nil &&
        Set(device.enabledRuntimeInstances.map(\.id)).isSuperset(of: [first, current, other])
    }
    let workspace = ConversationWindowModel(application: device, kind: .workspace)
    let tab = workspace.focused
    let store = tab.store
    store.start(.observeOnly)
    precondition(store.createConversation(runtimeID: instance))
    let draftID = store.loadedConversationID!
    let owner = device.composerInputs.ownerID!
    let key = ComposerContextKey.conversation(ownerId: owner, conversationId: draftID)
    let bytes = Data("registration review attachment".utf8)
    let attachment = try! transport.uploadComposerAttachment(name: "registration-draft.txt", bytes: bytes)
    let text = "旧注册号的草稿正文"
    let saved = ComposerInputContent(text: text, attachments: [attachment])
    let seeded = try! transport.composerInputs(.ensure(context: key, inputId: UUID().uuidString.lowercased(), seed: saved)).state!
    let binding = seeded.bindings.first { $0.context == key }!
    let stored = seeded.inputs.first { $0.id == binding.inputId }!
    if stored.content != saved {
        _ = try! transport.composerInputs(.save(inputId: stored.id, expectedRevision: stored.revision, content: saved))
    }
    let previous = seeded.targets.first { $0.context == key }
    _ = try! transport.composerInputs(.saveTarget(context: key, expectedRevision: previous?.revision,
        choices: .init(runtimeId: first, runtimeOwnerId: owner, choices: [], choiceEdited: true)))
    device.composerInputs.poll(force: true)
    waitForCohubCheck("读取已种入的 R1 草稿") {
        device.composerInputs.inputID(for: draftID) == UUID(uuidString: binding.inputId) &&
        device.composerInputs.targetChoices(for: draftID)?.runtimeId == first
    }
    let input = workspace.composer(for: tab)
    func context() -> ComposerContext { ComposerContext(tab: tab, model: input) }
    let composer = ComposerViewController(
        store: store, model: input, layout: workspace, send: { context().send() }, steer: {},
        submission: { context().submission() }, resume: {}, inputTab: tab)
    let dark = env["VELUNE_CHECK_IMPORT_APPEARANCE"] == "dark"
    let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)!
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 820, height: 360),
                          styleMask: [.borderless], backing: .buffered, defer: false)
    window.appearance = appearance
    window.contentViewController = composer
    composer.view.layoutSubtreeIfNeeded()
    precondition(composer.view.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == appearance.name)
    waitForCohubCheck("原生输入栏载入种入的正文和附件", diagnostic: {
        "input=\(input.id) binding=\(binding.inputId) text=\(input.submission) attachments=\(input.attachments.count) issue=\(context().inputIssue ?? "none")"
    }) {
        input.submission == text && input.attachments.count == 1 &&
        (try? Data(contentsOf: input.attachments[0])) == bytes
    }
    let before = input.savedDraft
    let accepted = store.acceptedSubmissions
    _ = try! transport.catalogOperation(.write, source: "registration-fixture") {
        try $0.deleteAgentHarness(harnessId: first)
    }
    device.applyList(try! transport.list())
    let submit = composerCheckButton(in: composer.view, id: "composer-submit")!
    waitForCohubCheck("原生发送按钮呈现注册差异", diagnostic: {
        "selected=\(store.composerTargetChoices?.runtimeId ?? "none") issue=\(composer.actions.issue.stringValue) core=\(store.composerTargetIssue ?? "none")"
    }) {
        !submit.isEnabled && composer.actions.issue.stringValue.contains("所选注册号：registration-r1")
    }
    let diagnostic = composer.actions.issue.stringValue
    precondition(diagnostic.contains("Cohub 10") && diagnostic.contains("Claude Code（Cohub yuan）")
                 && diagnostic.contains("已导入注册号依次为：registration-r2、registration-r3"))
    context().send()
    precondition(store.acceptedSubmissions == accepted && input.savedDraft == before
                 && input.submission == text && (try! Data(contentsOf: input.attachments[0])) == bytes)
    precondition(device.composerInputs.targetChoices(for: draftID)?.runtimeId == first)

    let picker = AgentModelPickerController()
    picker.update(input: { context() }, window: workspace, reset: true)
    let menu = picker.checkAgents!
    let matches = menu.items.filter { $0.title.hasPrefix("Claude Code（Cohub yuan）") }
    precondition(matches.count == 2 && Set(matches.map(\.title)) == [
        "Claude Code（Cohub yuan） (\(current))",
        "Claude Code（Cohub yuan） (\(instance)#claude@registration-r3)"
    ])
    let index = menu.items.firstIndex { $0.title.hasSuffix("(\(current))") }!
    menu.performActionForItem(at: index)
    precondition(store.explicitComposerAgentID == current, "原生菜单必须先把 R2 写入当前草稿的本地选择")
    precondition(store.checkAccess.composerTargetRequestID != nil || context().nextTurnAgentID == current,
                 "重选后应立即准备 R2，不能受 R1 失败重试间隔影响")
    waitForCohubCheck("原生菜单重选 R2 后恢复发送准备", diagnostic: {
        "selected=\(store.explicitComposerAgentID ?? "none") runtime=\(context().nextTurnAgentID ?? "none") issue=\(context().inputIssue ?? "none") enabled=\(submit.isEnabled) canSend=\(store.canSend)"
    }) {
        context().nextTurnAgentID == current && context().submission().canSubmitDraft &&
        submit.isEnabled && composer.actions.issue.isHidden
    }
    precondition(input.savedDraft == before && store.acceptedSubmissions == accepted && !NSApp.isActive)
    let persisted = try! transport.composerInputs(.read(sinceRevision: nil)).state!
    precondition(persisted.inputs.first { $0.id == binding.inputId }?.content == saved &&
                 persisted.targets.first(where: { $0.context == key })?.choices.runtimeId == current)
    print("PASS \(dark ? "dark" : "light") registration guard: \(diagnostic)")
    print("PASS native agent menu: \(matches.map(\.title)); R2 ready, text and attachment preserved")
}

@MainActor private func checkCohubConversationActions(device: DeviceStore, runtime: String) {
    let summary = ConversationSummary(id: "\(runtime):space/session", title: .native("合成会话"),
        updatedAtUnixMs: nil, createdAtUnixMs: nil, runtimeId: runtime, cwd: nil,
        canRename: true, canDelete: false, parentConversationId: nil, nativeReadState: nil)
    let mapped = BindingMapping.conversation(summary)
    precondition(mapped.nativeID == "space/session")
    var remembered = mapped
    remembered.nativeID = ""
    precondition(mapped.organized(like: remembered).nativeID == "space/session")
    remembered.nativeID = "canonical-space/canonical-session"
    precondition(mapped.organized(like: remembered).nativeID == remembered.nativeID)

    var queued = QueuedMessage(id: "cohub-queued:mobile", submissionId: "submission", text: "来自移动端",
                               attachments: [], editContext: nil, steerAvailability: .available)
    queued.actions.remove.enabled = true
    queued.actions.steer.enabled = true
    var followUp = FollowUp()
    followUp.queue = [queued]
    followUp.canQueue = true
    followUp.canSteer = true
    let store = ConversationStore(device: device)
    let snapshot = DeliveredSnapshot(cursor: .init(generation: 1, sequence: 1), base: nil,
        messageIds: [], messages: [], conversation: summary, contextRuntimeId: runtime,
        resourceId: "space/session", modelRecordKey: nil, runState: .running, stopTarget: "cohub-turn", transcriptTurns: [],
        usage: .init(), transcriptItems: [], transcriptOutline: [], transcriptMessageIdentities: [],
        messageIdentityConfirmations: [], pendingInteractions: [],
        actions: .init(inputAccess: .editable, canSend: false, canCancel: true, canSwitch: true),
        followUp: followUp, subAgents: [], collaborators: [])
    store.checkAccess.apply(BindingMapping.snapshot(snapshot))
    precondition(!store.sidebarConversations.contains { $0.id == summary.id })
    precondition(store.conversation(id: summary.id)?.resolvedNativeID == "space/session")
    let localDevice = DeviceStore.preview()
    let local = localDevice.previewSnapshots["sample-2"]!.conversation
    let localStore = ConversationStore(device: localDevice)
    localDevice.setBackgroundAdmissionActivity(running: [local.id])
    device.setBackgroundAdmissionActivity(running: [mapped.id])
    defer { device.setBackgroundAdmissionActivity(running: []) }
    precondition(store.isRunning(mapped) && localStore.isRunning(local))
    precondition(store.canArchive(mapped))
    precondition(!localStore.canArchive(local))
    precondition(store.canArchive(mapped, activity: .read(mapped.id, on: device)))
    precondition(!localStore.canArchive(local, activity: .read(local.id, on: localDevice)))
    let queue = SendQueueController(store: store, composer: ComposerModel(), prepareContext: {}, edit: { _ in })
    precondition(!queued.actions.edit.enabled)
    precondition(queued.actions.moves.isEmpty)
    precondition(queued.actions.steer.enabled)
    precondition(queue.canRemoveSelection([queued]))
    var pendingSteer = queued
    pendingSteer.pendingSteer = true
    pendingSteer.actions.steer.enabled = false
    pendingSteer.actions.steer.disabledReason = "已安排插入本轮，正在等待当前工具调用结束"
    var updated = snapshot
    updated.cursor.sequence += 1
    updated.followUp.queue = [pendingSteer]
    store.checkAccess.apply(BindingMapping.snapshot(updated))
    precondition(store.followUp.queue == [pendingSteer])
    precondition(!pendingSteer.actions.steer.enabled)
    precondition(queue.canRemoveSelection([pendingSteer]) && queue.canRemoveSelection([queued]),
                 "actions-only 变化不能作废已捕获的删除 review；版本或正文变化由核心按 expectedRevision 拒绝")
    var unconfirmed = queued
    unconfirmed.id = "local-unconfirmed"
    unconfirmed.operationId = "attempt"
    unconfirmed.deliveryLocked = true
    unconfirmed.actions.remove.enabled = false
    unconfirmed.actions.remove.disabledReason = "此排队消息正在确认或需要核对发送结果"
    updated.cursor.sequence += 1
    updated.followUp.queue = [pendingSteer, unconfirmed]
    updated.followUp.paused = .deliveryUnknown
    store.checkAccess.apply(BindingMapping.snapshot(updated))
    precondition(!pendingSteer.deliveryLocked && unconfirmed.deliveryLocked)
    precondition(queue.canRemoveSelection([pendingSteer]) && !queue.canRemoveSelection([unconfirmed]))
    precondition(!queue.canRemoveSelection([pendingSteer, unconfirmed]), "混选待确认和可删除消息时不得只删除一部分")
    print("PASS Cohub conversation actions: off-list copy ID, server queue actions, local delivery lock and archive while running")
}

@MainActor private func checkCohubForkOrigin() {
    let marker = DeliveredMessage(id: "cohub-fork-origin:child", role: .system, blocks: [
        .notice(text: #"分叉自 [父会话 \[工作\]](cohub://spaces/space/sessions/parent)"#),
    ])
    guard case .text(let text) = RenderedMessage(marker).blocks.first else {
        fatalError("Cohub 分叉来源应渲染为独立文本")
    }
    precondition(text.string == "分叉自 父会话 [工作]")
    let linkRange = (text.string as NSString).range(of: "父会话 [工作]")
    let link = text.attribute(.link, at: linkRange.location, effectiveRange: nil)
    let url = (link as? URL)?.absoluteString ?? (link as? String)
    precondition(url == "cohub://spaces/space/sessions/parent")
    precondition(CohubSessionLink.conversationID(from: url!, currentConversationID: "cohub-1:space/child") == "cohub-1:space/parent")
    precondition(text.attribute(.link, at: 0, effectiveRange: nil) == nil)

    let anchor = DeliveredMessage(id: "cohub-user:anchor", role: .user, blocks: [.text(text: "合成轮次")])
    let turn = TranscriptTurn(id: "turn:anchor", userMessageId: anchor.id, segments: [TranscriptSegment(id: "turn:anchor", workMessageIds: [], workSteps: [], workStatus: [], live: nil, reply: nil, isRunning: false, showsTurnDetails: true)], durationMs: nil, isRunning: false, canFork: true, outcome: .failed, settings: nil, usage: nil)
    let transcript = TranscriptModel()
    transcript.apply(TranscriptFixture([anchor, marker], turns: [turn]), editing: .asReported)
    precondition(transcript.rows.first?.fork == anchor.id && transcript.rows.first?.edit == false)
    precondition(transcript.rows.last?.message.id == marker.id)
    print("PASS Cohub fork: clickable origin and fork action on a settled turn without a reply")
}

@MainActor private func checkCohubFirstTurnIdentity(runtime: String) {
    let draft = DeliveredSnapshot(cursor: .init(generation: 1, sequence: 1), base: nil,
        messageIds: [], messages: [],
        conversation: .init(id: "\(runtime):draft", title: .untitled, updatedAtUnixMs: nil,
            createdAtUnixMs: nil, runtimeId: runtime, cwd: nil, canRename: true, canDelete: false,
            parentConversationId: nil, nativeReadState: nil),
        contextRuntimeId: runtime, resourceId: nil, modelRecordKey: nil, runState: .idle,
        transcriptTurns: [], usage: .init(), transcriptItems: [], transcriptOutline: [], transcriptMessageIdentities: [],
        messageIdentityConfirmations: [], pendingInteractions: [],
        actions: .init(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: false),
        followUp: .init(), subAgents: [], collaborators: [])
    let created = SnapshotResult(snapshot: draft)
    var remote = draft
    remote.resourceId = "space/session"
    remote.conversation.id = "\(runtime):space/session"
    remote.runState = .running
    let receipt = SnapshotResult(snapshot: remote, submissionReceipt: .sending)
    var published: [String] = []
    let received = try! Transport.sendCreatedConversation(created, runtimeKind: .cohub, onCreated: {
        published.append($0.snapshot!.conversation.id)
    }) { dispatched in
        precondition(dispatched == draft && published.isEmpty, "首轮派发前不公布 Cohub 草稿身份")
        return receipt
    }
    precondition(published == [remote.conversation.id] && received == receipt)
    let failed = Result {
        try Transport.sendCreatedConversation(created, runtimeKind: .cohub, onCreated: { _ in
            preconditionFailure("未派发的 Cohub 草稿不得成为正式会话")
        }) { _ in throw TransportError.submissionCancelled }
    }
    guard case .failure = failed else { preconditionFailure("取消派发应保留草稿") }
    print("PASS Cohub first turn: publishes only the cloud identity returned by dispatch; cancellation keeps the draft")
}

@MainActor private func checkCohubModelCatalog(transport: Transport, runtime: String) {
    let projectA = NewConversationProject(key: "cohub-space:draft-a", name: "A", runtimeID: runtime, directories: [])
    let projectB = NewConversationProject(key: "cohub-space:draft-b", name: "B", runtimeID: runtime, directories: [])
    let delayed = NewConversationProject(key: "cohub-space:delayed", name: "Delayed", runtimeID: runtime, directories: [])
    var list = try! transport.list()
    list.workingDirectoryProjects[runtime] = [
        WorkingDirectoryProject(project: projectA.key, name: projectA.name, canSelectProject: true, directories: []),
        WorkingDirectoryProject(project: "/synthetic/local", name: "本地项目", canSelectProject: false, directories: ["/synthetic/local"]),
    ]
    let device = composerFixture(transport: transport, list: list)
    let store = ConversationStore(device: device)
    let tab = ConversationTab(activeStore: store)
    let input = ComposerModel()
    let blocked = DispatchSemaphore(value: 0)
    let reads = OSAllocatedUnfairLock(initialState: [String]())
    let read: ConversationModelCatalogs.Read = { runtimeID, target in
        let conversation = target?.conversationID
        let project = target?.project
        precondition(runtimeID == runtime)
        let identity = conversation ?? project ?? "default"
        reads.withLock { $0.append(identity) }
        if identity == delayed.key { blocked.wait() }
        return VeluneBindings.RuntimeModelCatalog(models: [RuntimeModel(selection: .native(providerId: "synthetic", modelId: identity), name: identity, reasoningEfforts: ["low"])], observedAtMs: nil, refreshing: false, refreshFailure: nil)
    }
    store.readModelCatalogForCheck = read
    func pickerCatalog() -> RuntimeModelCatalog? { ComposerContext(tab: tab, model: input).modelCatalog }
    func waitForModel(_ expected: String) {
        waitForCohubCheck("模型目录：\(expected)") { pickerCatalog()?.models?.map(\.name) == [expected] }
    }
    precondition(store.createConversation(runtimeID: runtime, project: projectA))
    waitForModel(projectA.key)
    let composer = ComposerContext(tab: tab, model: input)
    precondition(composer.defaultWorkspaceTitle == "默认工作区")
    let choices = composer.workingDirectoryProjects.map(\.project)
    precondition(choices == [projectA.key], "Cohub 的选择器只显示可用的 Space，实际选项：\(choices)")
    store.loadModelCatalog()
    precondition(pickerCatalog()?.models?.map(\.name) == [projectA.key], "同一草稿 Space 复用目录")
    let canonical = "cohub-space:[\"\(runtime)\",\"draft-a\"]"
    for key in [canonical, "draft-a"] {
        precondition(device.cohubModelCatalogs.catalog(for: runtime, target: .init(project: key))?.models?.map(\.name) == [projectA.key])
    }
    store.setUnsentProject(projectB)
    precondition(pickerCatalog()?.models == nil, "切换后立刻隐藏旧 Space 模型")
    precondition(store.modelCatalog(for: runtime)?.models == nil)
    waitForModel(projectB.key)
    store.setUnsentProject(delayed)
    precondition(pickerCatalog()?.models == nil)

    func openActive(_ id: String, in store: ConversationStore) {
        store.checkAccess.isDraft = false
        let active = Conversation(id: id, title: "合成会话", updatedAtUnixMs: nil, runtimeID: runtime, cwd: nil)
        store.checkAccess.apply(ConversationSnapshot(conversation: active, contextRuntimeID: runtime,
            modelRecordKey: nil, runState: .idle, messages: [],
            actions: ConversationActions(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)))
    }
    openActive("synthetic-active-a", in: store)
    precondition(store.modelCatalog(for: runtime)?.models == nil)
    blocked.signal()
    store.loadModelCatalog(runtimeID: runtime)
    waitForCohubCheck("活动会话 A 的目录") { store.modelCatalog(for: runtime)?.models?.map(\.name) == ["synthetic-active-a"] }
    openActive("synthetic-active-b", in: store)
    precondition(store.modelCatalog(for: runtime)?.models == nil)
    store.loadModelCatalog(runtimeID: runtime)
    waitForCohubCheck("活动会话 B 的目录") { store.modelCatalog(for: runtime)?.models?.map(\.name) == ["synthetic-active-b"] }
    let first = "\(runtime):draft-a/first"
    let second = "\(runtime):draft-a/second"
    openActive(first, in: store)
    precondition(store.modelCatalog(for: runtime)?.models?.map(\.name) == [projectA.key])
    store.loadModelCatalog(runtimeID: runtime)
    openActive(second, in: store)
    precondition(store.modelCatalog(for: runtime)?.models?.map(\.name) == [projectA.key],
                 "同一 Space 的两个会话直接命中草稿目录")
    store.loadModelCatalog(runtimeID: runtime)

    let otherTab = ConversationStore(device: device)
    otherTab.readModelCatalogForCheck = read
    openActive(first, in: otherTab)
    precondition(otherTab.modelCatalog(for: runtime)?.models?.map(\.name) == [projectA.key],
                 "新标签页读取同一份已就绪的目录")
    otherTab.loadModelCatalog(runtimeID: runtime)
    precondition(reads.withLock { !$0.contains(first) && !$0.contains(second) })

    store.reloadModelCatalog(runtimeID: runtime)
    guard case .refreshing(let previous) = store.modelCatalog(for: runtime) else {
        preconditionFailure("显式重读应保留同 Space 的可用目录")
    }
    precondition(previous.map(\.name) == [projectA.key])
    precondition(otherTab.modelCatalog(for: runtime) == .refreshing(previous),
                 "同 Space 标签页在重读期间共享旧目录")
    waitForCohubCheck("显式重读通过实际会话目标派发") {
        store.modelCatalog(for: runtime)?.models?.map(\.name) == [second]
    }
    precondition(otherTab.modelCatalog(for: runtime)?.models?.map(\.name) == [second])
    precondition(reads.withLock { $0.filter { $0 == second }.count == 1 })

    precondition(store.createConversation(runtimeID: runtime))
    waitForModel("default")
    print("PASS Cohub ConversationStore: shared Space catalogs across sessions and tabs, stale load isolation, scoped reload and Home")
}

@MainActor private func checkCohubAtCompletion(transport: Transport, cohubRuntimeID: String) {
    let tempDir = DevelopmentCheck.temporaryDirectory
        .appendingPathComponent("velune-cohub-at-check-\(UUID().uuidString)", isDirectory: true)
    let agentDir = tempDir.appendingPathComponent("claude-dir", isDirectory: true)
    let projectDir = tempDir.appendingPathComponent("velune-proj", isDirectory: true)
    let workDir = tempDir.appendingPathComponent("workspace", isDirectory: true)
    try! FileManager.default.createDirectory(at: agentDir, withIntermediateDirectories: true)
    try! FileManager.default.createDirectory(at: projectDir, withIntermediateDirectories: true)
    try! FileManager.default.createDirectory(at: workDir, withIntermediateDirectories: true)
    try! Data("hello".utf8).write(to: workDir.appendingPathComponent("local-note.md"))
    defer { try? FileManager.default.removeItem(at: tempDir) }

    let localRuntimeID = "synthetic-claude"
    _ = try! transport.upsertRuntime(
        RuntimeInstance(enabled: true, id: localRuntimeID, name: "Local Claude", typeId: .claudeCode, gatewayId: "default",
                        settings: ["binary": "/synthetic/claude", "nodeBinary": "/synthetic/node", "agentDir": agentDir.path]),
        execution: RuntimeExecution(transport: .local, home: .inherit, remoteResourcesDirectory: nil)
    )
    var list = try! transport.list()
    list.workingDirectoryProjects[cohubRuntimeID] = [
        WorkingDirectoryProject(project: "cohub-space:[\"\(cohubRuntimeID)\",\"10000000-0000-4000-8000-000000000001\"]",
                                name: "context", canSelectProject: true, directories: []),
        WorkingDirectoryProject(project: "cohub-space:[\"\(cohubRuntimeID)\",\"10000000-0000-4000-8000-000000000002\"]",
                                name: "模型接入", canSelectProject: true, directories: []),
        WorkingDirectoryProject(project: "cohub-space:[\"\(cohubRuntimeID)\",\"10000000-0000-4000-8000-000000000003\"]",
                                name: "团队 [A]", canSelectProject: true, directories: []),
        WorkingDirectoryProject(project: "/synthetic/ignored", name: "Ignored", canSelectProject: false, directories: ["/synthetic/ignored"]),
    ]
    list.workingDirectoryProjects[localRuntimeID] = [
        WorkingDirectoryProject(project: projectDir.path, name: "Velune 空间", canSelectProject: false, directories: [projectDir.path]),
    ]
    let device = composerFixture(transport: transport, list: list)
    precondition(device.enabledRuntimeInstances.contains { $0.id == localRuntimeID }, "配置快照应读到合成的本地代理")
    let store = ConversationStore(device: device)
    let model = ComposerModel()
    model.attach(store)
    let editor = ComposerEditorController(model: model)
    let editorHost = editor.scrollView
    defer { withExtendedLifetime(editor) {} }
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 520, height: 200), styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentView = editorHost
    editorHost.layoutSubtreeIfNeeded()
    waitForCohubCheck("绑定 ComposerTextView") { model.textView != nil }
    let textView = model.textView!

    func replaceInput(_ value: String) {
        textView.insertText(value, replacementRange: NSRange(location: 0, length: (textView.string as NSString).length))
        textView.setSelectedRange(NSRange(location: (textView.string as NSString).length, length: 0))
        model.updateCompletion()
    }

    let cohubConversation = Conversation(id: "synthetic-cohub-at", title: "Cohub @", updatedAtUnixMs: nil, runtimeID: cohubRuntimeID, cwd: nil)
    store.checkAccess.apply(ConversationSnapshot(conversation: cohubConversation, contextRuntimeID: cohubRuntimeID,
        modelRecordKey: nil, runState: .idle, messages: [],
        actions: ConversationActions(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)))

    replaceInput("@")
    guard let spaceList = model.completion else { fatalError("Cohub `@` 应弹出 Space 列表") }
    precondition(spaceList.kind == .reference)
    precondition(spaceList.items.map(\.title) == ["context", "模型接入", "团队 [A]"])
    precondition(spaceList.items.allSatisfy { $0.kind == .space })

    if let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] {
        let list = ComposerCompletionList()
        list.update(spaceList) { _ in }
        let input = NSTextField(string: "@")
        let host = NSStackView(views: [list, input])
        host.orientation = .vertical
        host.alignment = .width
        host.spacing = 8
        host.edgeInsets = NSEdgeInsets(top: 16, left: 16, bottom: 16, right: 16)
        list.heightAnchor.constraint(equalToConstant: list.preferredHeight).isActive = true
        let previewWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 460, height: 220), styleMask: [.borderless], backing: .buffered, defer: false)
        previewWindow.contentView = host
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        host.layoutSubtreeIfNeeded()
        if let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) {
            host.cacheDisplay(in: host.bounds, to: bitmap)
            try! bitmap.representation(using: .png, properties: [:])!.write(
                to: URL(fileURLWithPath: output, isDirectory: true).appendingPathComponent("cohub-at-completion.png"))
        }
    }

    replaceInput("@ctx")
    precondition(model.completion?.items.map(\.title) == ["context"])
    model.acceptCompletion(at: 0)
    precondition(textView.string == "@[context](cohub://spaces/10000000-0000-4000-8000-000000000001) ")

    replaceInput("请查看 @团队")
    precondition(model.completion?.items.map(\.title) == ["团队 [A]"])
    model.acceptCompletion(at: 0)
    precondition(textView.string == "请查看 @[团队 \\[A\\]](cohub://spaces/10000000-0000-4000-8000-000000000003) ")

    replaceInput("foo@ctx")
    precondition(model.completion == nil, "词中 `@` 不触发补全")

    precondition(store.createConversation(runtimeID: localRuntimeID))
    waitForCohubCheck("等待非 Cohub 草稿切换目标") { store.nextTurn?.runtimeId == localRuntimeID }
    replaceInput("@")
    precondition(model.completion?.items.map(\.kind) == [.project])
    precondition(model.completion?.items.first?.title == "Velune 空间")

    store.setUnsentWorkingDirectory(workDir.path)
    replaceInput("@")
    waitForCohubCheck("等待工作目录文件索引与项目合并") {
        (model.completion?.items.contains { $0.kind == .file && $0.title == "local-note.md" } ?? false)
            && (model.completion?.items.contains { $0.kind == .project && $0.title == "Velune 空间" } ?? false)
    }
    if let projectIdx = model.completion?.items.firstIndex(where: { $0.kind == .project }) {
        model.acceptCompletion(at: projectIdx)
        precondition(textView.string == projectDir.path + " ")
    } else {
        fatalError("应包含非 Cohub 项目补全项")
    }
    withExtendedLifetime(window) {}
    precondition(
        CohubSessionLink.conversationID(
            from: "cohub://spaces/10000000-0000-4000-8000-000000000004/sessions/20000000-0000-4000-8000-000000000002",
            currentConversationID: "cohub-1:10000000-0000-4000-8000-000000000002/20000000-0000-4000-8000-000000000001"
        ) == "cohub-1:10000000-0000-4000-8000-000000000004/20000000-0000-4000-8000-000000000002"
    )
    precondition(
        CohubSessionLink.conversationID(
            from: "cohub://spaces/10000000-0000-4000-8000-000000000004",
            currentConversationID: "cohub-1:10000000-0000-4000-8000-000000000002/20000000-0000-4000-8000-000000000001"
        ) == nil
    )
    print("PASS Cohub @ completion & session links: Spaces, bracket escaping, mid-word guard, non-Cohub Projects + files, cohub://sessions links")
}

/// Use the real catalog consumer with a fixed projection of the synthetic Spaces.
@MainActor private func composerFixture(transport: Transport, list: ConfigurationSnapshot) -> DeviceStore {
    let device = DeviceStore(transport: transport)
    device.applyList(list)
    return device
}

@MainActor private func waitForCohubCheck(_ label: String, diagnostic: (() -> String)? = nil, _ ready: () -> Bool) {
    let deadline = Date().addingTimeInterval(15)
    while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
    precondition(ready(), "Cohub 检查超时：\(label) \(diagnostic?() ?? "")")
}
#endif
