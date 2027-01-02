#if VELUNE_DEV_CHECKS
import AppKit
import Foundation
import VeluneBindings

extension Transport {
    // 只锁定这次合成检查的提交目标。保留读取能力，也不依赖核心暂存文件的命名。
    func withLockedFixtureFile(_ name: String, perform: () throws -> Void) rethrows {
        let path = stateDirectory.appendingPathComponent(name).path
        guard chflags(path, UInt32(UF_IMMUTABLE)) == 0 else { preconditionFailure("无法锁定合成配置 \(name)") }
        defer {
            if chflags(path, 0) != 0 { preconditionFailure("无法解锁合成配置 \(name)") }
        }
        try perform()
    }
}

extension DeviceStore {
    static func checkSettingsRequests(home: URL) {
        func expectRejection<T>(_ submit: (@escaping (Result<T, Error>) -> Void) -> Void,
                                file: StaticString = #fileID, line: UInt = #line) {
            var replies = 0
            submit { result in
                guard case .failure = result else { preconditionFailure("应拒绝请求", file: file, line: line) }
                replies += 1
                precondition(replies == 1, "同一请求重复回执", file: file, line: line)
            }
            precondition(replies == 1, "未入队的请求应立即结束等待", file: file, line: line)
        }

        let preview = DeviceStore.preview()
        let editor = RuntimeEditorController(store: preview, instance: preview.runtimeInstances.first!)
        _ = editor.view
        precondition(editor.draft.executionReady, "预览编辑器必须能在没有核心的情况下打开样例")
        let auth = CohubAuthController(store: preview, runtimeID: "synthetic") { _ in
            preconditionFailure("被拒绝的登录不能打开验证页面")
        }
        auth.start()
        let labels = nativeCheckText(in: auth.view)
        precondition(!labels.contains("正在发起 Cohub 登录…") && labels.contains(where: { $0.contains("预览不会启动代理登录") }),
                     "启动被拒绝后必须结束等待并显示原因")

        expectRejection { preview.agentInfo(runtimeID: "synthetic", completion: $0) }
        expectRejection { preview.startRuntimeAuthentication("synthetic", completion: $0) }
        expectRejection { preview.logoutRuntimeAuthentication("synthetic", completion: $0) }
        expectRejection { preview.fetchPublicModelCatalog(completion: $0) }
        expectRejection { preview.previewProviderImport(runtimeID: "synthetic", completion: $0) }
        precondition(preview.pendingOperations.isEmpty)

        let disconnected = Transport(stateDirectory: home.appendingPathComponent("settings-offline"),
                                     telemetry: .failure(TransportError.unavailable), remote: {
            throw TransportError.rejected("合成设备暂时不可达")
        })
        let offline = DeviceStore(transport: disconnected, peerID: "synthetic-offline")
        let login = CohubAuthController(store: offline, runtimeID: "synthetic") { _ in
            preconditionFailure("离线设备不应打开验证页面")
        }
        login.start()
        precondition(offline.isPerforming(.runtimeLogin))
        let offlineDeadline = Date().addingTimeInterval(10)
        while offline.isPerforming(.runtimeLogin), Date() < offlineDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        precondition(offline.pendingOperations.isEmpty && nativeCheckButton(login.view, "登录 Cohub")?.isEnabled == true,
                     "断连失败后必须能重试，不能一直停在发起登录")

        let transport = Transport(stateDirectory: home.appendingPathComponent("settings-requests"), resourcesDirectory: Bundle.main.resourceURL!)
        let device = DeviceStore(transport: transport)
        let previewData = ProviderImportPreview(contractVersion: 1, sourceFingerprint: "", targetFingerprint: "",
            sdkVersion: "", runtimeId: "synthetic", providers: [], warnings: [], sourceLabel: "Pi", token: "")
        let old = ProviderImportPlan(gatewayID: "old-gateway", preview: previewData)
        expectRejection { device.applyProviderImport(old, selections: [], conflicts: .replaceExisting, completion: $0) }

        var readReturned = false
        device.catalogOperation(.read, source: "settingsCheck", operation: { _ in () }) { result in
            if case .success = result { readReturned = true }
        }
        precondition(!device.isUpdatingAgents, "后台读取环境不能禁用代理编辑器")
        var results: [Bool] = []
        func submit(_ succeed: Bool) {
            device.catalogOperation(.write, source: "settingsCheck", operation: { _ -> Void in
                if !succeed { throw TransportError.unavailable }
            }) { result in
                precondition(device.isUpdatingAgents == results.isEmpty, "两次写入都返回后才能重新启用编辑器")
                switch result {
                case .success: results.append(true)
                case .failure: results.append(false)
                }
            }
        }
        submit(false)
        submit(true)
        precondition(device.isUpdatingAgents, "提交配置变更时应防止重复编辑")
        let deadline = Date().addingTimeInterval(15)
        while results.count < 2, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(readReturned && results == [false, true] && device.pendingOperations.isEmpty)

        var closed = false
        device.shutdown { result in
            if case .success = result { closed = true }
        }
        precondition(device.isShuttingDown)
        expectRejection { device.agentInfo(runtimeID: "synthetic", completion: $0) }
        expectRejection { device.startRuntimeAuthentication("synthetic", completion: $0) }
        precondition(device.pendingOperations.isEmpty)
        while !closed, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(closed)
        print("PASS 设备设置请求：预览和关闭立即拒绝，断连允许重试，排队成功与失败各回执一次")
    }

    static func checkRuntimeChoiceCommit(transport: Transport) throws {
        let runtime = "synthetic-codex"
        func choice(_ model: String) -> RuntimeComposerChoices {
            RuntimeComposerChoices(runtimeId: runtime, runtimeType: .codex166,
                                   lastChosen: TurnChoice(model: .native(providerId: nil, modelId: model)))
        }
        func wait(_ condition: () throws -> Bool, _ failure: String) throws {
            let deadline = Date().addingTimeInterval(5)
            while try !condition() {
                guard Date() < deadline else { throw TransportError.rejected(failure) }
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
        }
        let original = choice("model-a")
        let updated = choice("model-b")
        try transport.setRuntimeComposerChoices(original)
        let store = DeviceStore(transport: transport)
        store.start()
        try wait({ store.runtimeComposerChoices[runtime] == original }, "fixture did not load model A")
        let saveSource = L10n.text("保存代理的选择")
        try transport.withLockedFixtureFile("composer-choices.json") {
            store.setRuntimeComposerChoices(updated)
            try wait({ store.problems.contains { $0.source == saveSource } }, "fixture did not hit the failed choice write")
        }
        let committed = try transport.composerChoices()
        precondition(committed.runtimes.contains(original) && store.runtimeChoiceForEditing(runtime) == original)
        store.setRuntimeComposerChoices(updated)
        try wait({ try transport.composerChoices().runtimes.contains(updated) && store.runtimeComposerChoices[runtime] == updated },
                 "selecting the same value after a failed save must retry the host write")
        try transport.setRuntimeComposerChoices(RuntimeComposerChoices(runtimeId: runtime, runtimeType: .codex166,
                                                                        lastChosen: TurnChoice()))
        print("PASS Mac runtime choice: same-value retry commits after a failed write")
    }

    static func checkIndependentRuntimeCatalog(home: URL) {
        let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
        let probe = RuntimeInstance(enabled: false, id: "catalog-entry", name: "Catalog Entry", typeId: .codex166,
                                     gatewayId: "default", settings: ["binary": "/usr/bin/true"])
        _ = try! transport.upsertRuntime(probe, execution: .init(transport: .local, home: .inherit, remoteResourcesDirectory: nil))
        transport.conversationListFailureForCheck = .rejected("synthetic conversation list failure")
        let store = DeviceStore(transport: transport)
        let controller = AgentSettingsController(store: store)
        controller.select(peer: nil)
        _ = controller.view
        let deadline = Date().addingTimeInterval(12)
        while (store.directory.readError == nil || controller.detail == nil), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.025))
        }
        precondition(store.directory.readError?.contains("synthetic conversation list failure") == true,
                     "独立目录检查需要真实经过会话列表失败分支")
        precondition(store.hasExecutionCatalog && store.runtimeCatalogError == nil
                     && !store.executionEnvironments.isEmpty && !store.runtimeTypes.isEmpty
                     && controller.detail != nil, "会话读取失败时仍需挂载真实代理页")
        let model = ConversationWindowModel(application: store, kind: .workspace)
        let snapshot = SessionListSnapshot(window: model, sections: model.aggregated.sections, key: false)
        precondition(!snapshot.items.contains { if case .deviceError = $0.content { return true }; return false })
        let committed = Date().addingTimeInterval(5)
        while !store.problems.contains(where: { store.directory.problem?.references($0) == true }), Date() < committed {
            RunLoop.main.run(until: Date().addingTimeInterval(0.025))
        }
        precondition(store.problems.contains { store.directory.problem?.references($0) == true })
        let library = controller.resources.node(nil)!.library
        let ready = Date().addingTimeInterval(10)
        while !library.isLoaded && Date() < ready { RunLoop.main.run(until: Date().addingTimeInterval(0.025)) }
        precondition(library.isLoaded, "会话列表不可用时也应读到资源目录")
        let savedItem = try! transport.saveResourceTemplate(ResourceTemplate(
            id: "", name: "列表断开时增加的指令", content: .instructions(body: "independent")))
        let update = Date().addingTimeInterval(10)
        while !library.catalog.summaries.contains(savedItem.summary), Date() < update {
            RunLoop.main.run(until: Date().addingTimeInterval(0.025))
        }
        precondition(store.directory.readError != nil && library.catalog.summaries.contains(savedItem.summary),
                     "会话列表持续读取失败时，资源库的变更通知仍须送达")
        print("PASS execution and resource catalogs stay live through a failed conversation list read")

        let isolated = Transport(stateDirectory: home.appendingPathComponent("agent-save"), resourcesDirectory: Bundle.main.resourceURL!)
        let environment = try! isolated.executionCatalog().environments.first { $0.kind == .local }!
        let writer = DeviceStore(transport: isolated)
        let agent = RuntimeInstance(enabled: false, id: "catalog-test", name: "Catalog Test", typeId: .codex166,
                                    gatewayId: "default", settings: ["binary": "/synthetic/codex"])
        isolated.catalogFailureForCheck = .rejected("synthetic catalog read failure")
        var saved: Result<AgentSaveReceipt, Error>?
        writer.saveAgent(agent, binding: .bound(runtimeId: environment.id, home: .inherit)) { saved = $0 }
        let saveDeadline = Date().addingTimeInterval(12)
        while saved == nil && Date() < saveDeadline { RunLoop.main.run(until: Date().addingTimeInterval(0.025)) }
        guard case .success(let receipt) = saved, receipt.agent.id == agent.id, receipt.catalogFailure != nil,
              writer.runtimeInstances.contains(where: { $0.id == agent.id }), writer.runtimeCatalogError != nil else {
            fatalError("已保存的代理必须保留，读取目录失败不能导致重写")
        }
        isolated.catalogFailureForCheck = nil
        let refreshed = try! isolated.executionCatalog()
        precondition(refreshed.connectionID(for: AgentID(agent.id)) == EnvironmentConnectionID(environment.id))
        drainProblemJournal(MacProblemJournal.shared(isolated))
        _ = try! problemWorkerResultForCheck { try isolated.close() }
        print("PASS saved agent remains committed when subsequent catalog refresh fails")
    }

    static func checkBackgroundSubmissionAdmission() {
        let home = DevelopmentCheck.temporaryDirectory.appendingPathComponent("velune-background-admission-\(UUID())", isDirectory: true)
        let transport = Transport(stateDirectory: home, telemetry: .failure(TransportError.unavailable), remote: {
            throw TransportError.rejected("synthetic background admission has no runtime")
        })
        let device = DeviceStore(transport: transport)
        device.prepareBackgroundAdmissionFixture()
        var idle = device.previewSnapshots["sample-0"]!
        idle.runState = .idle
        idle.actions.canSend = true
        idle.actions.canCancel = false
        idle.followUp = .init()
        device.keepPreviewSnapshot(idle)
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let store = window.focused.store
        var sequence: UInt64 = 0
        func adopt(_ value: ConversationSnapshot) {
            sequence += 1
            let conversation = value.conversation
            store.adopt(SnapshotResult(snapshot: DeliveredSnapshot(
                cursor: .init(generation: 1, sequence: sequence), base: nil,
                messageIds: [], messages: [],
                conversation: .init(id: conversation.id, title: .native(conversation.title),
                    updatedAtUnixMs: nil, createdAtUnixMs: nil, runtimeId: conversation.runtimeID,
                    cwd: nil, canRename: false, canDelete: false, parentConversationId: nil, nativeReadState: nil),
                contextRuntimeId: value.contextRuntimeID, resourceId: nil, modelRecordKey: nil,
                runState: value.runState, transcriptTurns: [], usage: .init(),
                transcriptItems: [], transcriptOutline: [], transcriptMessageIdentities: [],
                messageIdentityConfirmations: [], pendingInteractions: [], actions: value.actions,
                followUp: value.followUp, subAgents: [], collaborators: [])))
            store.prepareSyntheticComposerTargetForAdmissionCheck()
            let context = window.composerContext(for: window.focused)
            precondition(context.inputIssue == nil,
                         "提交准入检查必须先具备完整有效的输入和执行目标：\(context.inputIssue ?? "")")
        }
        var handoff = idle
        handoff.followUp.controlHandoff = .canRelease
        adopt(handoff)
        let release = store.controlCommand!
        precondition(release.action == .release && release.enabled && release.address == store.loadedAddress)
        handoff.followUp.controlHandoff = .releasing
        adopt(handoff)
        store.changeControl(release)
        precondition(store.controlCommand?.action == .cancelRelease && store.controlCommand?.enabled == true,
                     "交接开始后不能再执行旧的释放命令")
        handoff.followUp.controlHandoff = .released
        adopt(handoff)
        precondition(store.controlCommand?.action == .resume)
        adopt(idle)
        precondition(store.controlCommand == nil)
        var model = window.composer(for: window.focused)
        model.fillIfEmpty("背景任务运行时的新输入", attachments: [])
        device.setBackgroundAdmissionActivity(running: [idle.conversation.id])
        precondition(store.isRunning(idle.conversation), "后台活动仍应显示在会话列表")
        precondition(!store.isGenerating && store.canSend && !store.canQueue,
                     "后台活动不等于 LLM 正在回答，空闲核心快照应允许直接发送")
        let send = ComposerContext(tab: window.focused, model: model).submission()
        precondition(send.action == .send && send.canSubmitDraft, "有正文时必须提供可用的发送按钮")
        device.setBackgroundAdmissionActivity(running: [idle.conversation.id], busy: [idle.conversation.id])
        precondition(!store.canSend && !ComposerContext(tab: window.focused, model: model).submission().canSubmitDraft,
                     "新轮次活动先到时必须撤销旧空闲快照的发送资格")
        device.setBackgroundAdmissionActivity(running: [idle.conversation.id], elsewhere: [idle.conversation.id])
        precondition(!store.canSend, "外部活动先到时必须撤销旧空闲快照的发送资格")
        device.setBackgroundAdmissionActivity(running: [idle.conversation.id])
        precondition(store.canSend, "仅后台活动仍应允许直接发送")

        var running = idle
        running.conversation = device.previewSnapshots["sample-1"]!.conversation
        running.contextRuntimeID = running.conversation.runtimeID
        running.runState = .running
        running.actions.canSend = false
        running.actions.canCancel = true
        running.stopTarget = "running-turn"
        running.followUp.canQueue = true
        device.keepPreviewSnapshot(running)
        adopt(running)
        model = window.composer(for: window.focused)
        model.fillIfEmpty("正在回答时的新输入", attachments: [])
        let input = ComposerContext(tab: window.focused, model: model)
        let queued = input.submission()
        precondition(!store.canSend && store.canQueue && queued.action == .queue && queued.canSubmitDraft,
                     "真正的 LLM 运行仍应排队")
        precondition(input.submission(for: .menu) == queued && input.submission(for: .afterCommand).action == .none,
                     "菜单保留输入，执行命令后不能把命令文字当成待排队的正文")

        var external = idle
        external.conversation = device.previewSnapshots["sample-2"]!.conversation
        external.contextRuntimeID = external.conversation.runtimeID
        external.runState = .elsewhere
        external.actions.canSend = false
        external.actions.inputAccess = .externalController
        device.keepPreviewSnapshot(external)
        adopt(external)
        model = window.composer(for: window.focused)
        model.fillIfEmpty("外部运行时的新输入", attachments: [])
        precondition(!store.canSend && !store.canQueue && !ComposerContext(tab: window.focused, model: model).submission().canSubmitDraft,
                     "核心判定外部运行仍必须禁止提交")
        var availability = TakeoverAvailability(ownerToken: "fixture-owner", method: .session, unavailableReason: nil, confirmation: nil)
        external.actions.inputAccess = .externalQueue
        external.followUp.canQueue = true
        external.followUp.externalController = ExternalController(name: "Codex", usesOwnerSettings: true, takeover: availability)
        adopt(external)
        let queueInput = ComposerContext(tab: window.focused, model: model)
        precondition(queueInput.submission().action == .queue && queueInput.submission().canSubmitDraft,
                     "外部持有方接纳排队时，草稿必须能发送")
        precondition(!queueInput.executionChoicesEditable && store.controlCommand?.method == .session,
                     "沿用持有方设置时禁用选择器，两种接管可用时优先会话级")
        let failedCommand = store.controlCommand!
        store.takeoverFailure = (failedCommand, "fixture failure")
        precondition(store.currentTakeoverFailure == "fixture failure")
        external.followUp.externalController?.takeover.ownerToken = "different-owner"
        adopt(external)
        precondition(store.currentTakeoverFailure == nil, "A new owner must not inherit the previous failure")
        external.followUp.externalController?.takeover = availability
        adopt(external)
        store.takeoverFailure = (store.controlCommand!, "fixture failure")
        availability.method = .processConfirmed
        external.followUp.externalController?.takeover = availability
        adopt(external)
        precondition(store.currentTakeoverFailure == nil, "Changed takeover availability must clear the previous failure")
        precondition(store.controlCommand?.method == .processConfirmed,
                     "只有进程级可用时必须走进程级确认")
        availability.method = nil
        availability.unavailableReason = "fixture unavailable"
        external.followUp.externalController?.takeover = availability
        adopt(external)
        precondition(store.controlCommand == nil, "两种接管皆不可用时隐藏接管")
        store.close()
        try? FileManager.default.removeItem(at: home)
        FileHandle.standardError.write(Data("PASS background admission: background body sends, early turn/external activity blocks stale idle, actual turn queues, external snapshot blocks\n".utf8))
    }
}
#endif
