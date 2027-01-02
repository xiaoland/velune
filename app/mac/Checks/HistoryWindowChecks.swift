#if VELUNE_DEV_CHECKS
import AppKit
import Foundation
import VeluneBindings

@MainActor func historyWindowChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    guard let homePath = ProcessInfo.processInfo.environment["VELUNE_COMPOSER_CHECK_HOME"],
          homePath.hasPrefix("/tmp/"),
          let resourcesPath = ProcessInfo.processInfo.environment["VELUNE_CHECK_WINDOW_RESOURCES"] else {
        fatalError("历史窗口检查需要私有合成数据")
    }
    let home = URL(fileURLWithPath: homePath, isDirectory: true)
    let resources = URL(fileURLWithPath: resourcesPath, isDirectory: true)
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    let transport = Transport(stateDirectory: home, resourcesDirectory: resources)
    let runtimeID = "window-cohub"
    let conversationID = "\(runtimeID):space/long"
    let gateway = (try! transport.list()).gateways.first?.id ?? "default"
    _ = try! transport.upsertRuntime(RuntimeInstance(
        enabled: true, id: runtimeID, name: "Cohub 历史窗口", typeId: .cohub,
        gatewayId: gateway,
        settings: ["binary": "/usr/bin/false", "nodeBinary": resources.appendingPathComponent("node").path, "agentDir": home.path]
    ), execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    let device = DeviceStore(transport: transport)
    device.start()
    let historyCalls = resources.appendingPathComponent("history-calls")
    func wait(_ step: String, detail: () -> String = { "" }, _ ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(20)
        while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        if !ready() {
            let calls = (try? String(contentsOf: historyCalls, encoding: .utf8)) ?? ""
            fatalError("\(step)\n\(detail())\n\(calls)")
        }
    }
    wait("等待合成会话和输入目录") {
        device.composerInputs.ownerID != nil && device.composerInputs.state != nil
            && device.conversations.contains { $0.id == conversationID }
    }
    let store = ConversationStore(device: device)
    store.start(.observeOnly)
    let tab = ConversationTab(activeStore: store)
    let drafts = ComposerDrafts(device: device)
    store.selectConversation(id: conversationID)
    wait("首页应直接准备输入") {
        store.loadedConversationID == conversationID
            && store.nextTurn != nil && store.canSend
    }
    precondition(store.transcript.rows.contains { $0.message.id == "cohub-user:400" })
    precondition(store.conversationStatus.usage.contextTokens == 40)
    precondition(!store.conversationStatus.usage.tokensComplete)
    precondition(!store.transcript.rows.contains { $0.message.id == "cohub-user:396" })
    let input = drafts.model(for: .shared, tab: tab)
    ComposerContext(tab: tab, model: input).bindInput()
    let attachment = home.appendingPathComponent("window-note.txt")
    try! Data("window attachment".utf8).write(to: attachment)
    input.fillIfEmpty("continue from the window", attachments: [attachment])
    wait("首页输入应可提交", detail: {
        ComposerContext(tab: tab, model: input).inputIssue ?? "canSend=\(store.canSend), draft=\(!input.isEmpty)"
    }) {
        ComposerContext(tab: tab, model: input).submission().canSubmitDraft
    }
    ComposerContext(tab: tab, model: input).send()
    wait("原生接纳应更新窗口") {
        store.acceptedSubmissions == 1
            && store.transcript.rows.contains { $0.message.id == "cohub-user:new" }
    }
    precondition(store.transcript.rows.first { $0.message.id == "cohub-user:new" }?.message.blocks.contains {
        if case .file(let path, _) = $0 { return path.hasPrefix("/tmp/uploads/window/") }
        return false
    } == true)
    precondition(store.transcript.rows.contains { $0.message.id == "cohub-user:400" })
    precondition(store.olderHistory != nil)
    store.loadOlderHistory()
    wait("发送后应继续加载旧页") {
        store.transcript.rows.contains { $0.message.id == "cohub-user:396" }
            && store.transcript.rows.contains { $0.message.id == "cohub-user:new" }
    }
    let calls = try! String(contentsOf: historyCalls, encoding: .utf8)
    precondition(!calls.split(separator: "\n").contains { $0.hasPrefix("read ") })
    store.close()
    FileHandle.standardError.write(Data("PASS Mac history window: Composer used the first page, sent to the existing session, and loaded older messages without a full history read\n".utf8))
    exit(0)
}
@MainActor func codexWindowChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    guard let privateHome = ProcessInfo.processInfo.environment["VELUNE_COMPOSER_CHECK_HOME"],
          privateHome.hasPrefix("/tmp/"),
          let fixturePath = ProcessInfo.processInfo.environment["VELUNE_CHECK_WINDOW_RESOURCES"] else {
        fatalError("Codex 窗口检查需要隔离的合成数据")
    }
    let home = URL(fileURLWithPath: privateHome, isDirectory: true)
    let fixture = URL(fileURLWithPath: fixturePath, isDirectory: true)
    let runtimeID = "window-codex"
    let conversationID = "\(runtimeID):00000000-0000-7000-8000-000000000040"
    let selection = ModelSelection.native(providerId: nil, modelId: "model-b")
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    func wait(_ step: String, detail: () -> String = { "" }, _ ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(20)
        while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(ready(), "\(step)\n\(detail())")
    }
    func show(_ transport: Transport) -> ConversationWindowModel {
        let device = DeviceStore(transport: transport)
        device.start()
        wait("等待 Codex 会话与输入目录", detail: {
            "owner=\(device.composerInputs.ownerID != nil) state=\(device.composerInputs.state != nil) "
                + "conversations=\(device.conversations.map(\.id)) problems=\(device.problems.map(\.detail))"
        }) {
            device.composerInputs.ownerID != nil && device.composerInputs.state != nil
                && device.conversations.contains { $0.id == conversationID }
        }
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let store = window.focused.store
        store.start(.open(conversationID))
        wait("Codex 首页应直接可发送", detail: {
            "canSend=\(store.canSend) opening=\(store.isOpeningConversation) runState=\(String(describing: store.snapshot?.runState)) "
                + "actions=\(String(describing: store.snapshot?.actions)) next=\(String(describing: store.nextTurn)) "
                + "problems=\(device.problems.map(\.detail))"
        }) { store.canSend && store.nextTurn?.canStart == true }
        return window
    }
    let initial = Transport(stateDirectory: home, resourcesDirectory: fixture)
    _ = try! initial.upsertRuntime(RuntimeInstance(
        enabled: true, id: runtimeID, name: "Codex 历史窗口", typeId: .codex166,
        gatewayId: "default",
        settings: ["binary": fixture.appendingPathComponent("codex").path,
                   "agentDir": fixture.path, "nodeBinary": fixture.appendingPathComponent("node").path]
    ), execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    let initialWindow = show(initial)
    if CommandLine.arguments.contains("--check-native-draft") {
        checkNativeComposerDraft(initialWindow)
        initialWindow.focused.close()
        try! initial.close(mode: .stoppingWork)
        exit(0)
    }
    _ = try! initial.send(TurnSubmission(runtimeID: runtimeID, selection: selection,
            turn: ComposedTurn(text: "keep the native request", effort: "high", attachments: [])),
            to: .conversation(sourceRuntimeID: runtimeID, id: conversationID))
    wait("等待原生 ID 的请求记录写入") {
        (try? String(contentsOf: home.appendingPathComponent("turn-requests.json"), encoding: .utf8))?
            .contains("native-user-401") == true
    }
    initialWindow.focused.close()
    try! initial.close(mode: .stoppingWork)

    let reopened = Transport(stateDirectory: home, resourcesDirectory: fixture)
    let window = show(reopened)
    let tab = window.focused
    let store = tab.store
    wait("重新打开窗口应回填原生模型和 effort", detail: {
        "next=\(String(describing: store.nextTurn)) catalog=\(String(describing: store.nextTurnAgentID.flatMap { store.modelCatalog(for: $0) })) "
            + "settings=\(store.snapshot?.transcriptTurns.compactMap(\.settings) ?? [])"
    }) {
        // Once the catalog is read, a saved choice without a provider takes the matching entry's provider.
        guard case .native(_, "model-b")? = store.nextTurn?.model, store.nextTurn?.effortReady == true else { return false }
        return store.nextTurn?.effectiveEffort == "high"
    }
    precondition(!FileManager.default.fileExists(atPath: fixture.appendingPathComponent("history-calls").path))
    let coldUsage = store.conversationStatus.usage
    precondition(coldUsage.tokensComplete && coldUsage.sessionTokens == 4_812)
    precondition(coldUsage.contextTokens == 58 && coldUsage.contextWindow == 1000)
    let drafts = ComposerDrafts(device: store.device)
    let input = drafts.model(for: .shared, tab: tab)
    let context = ComposerContext(tab: tab, model: input)
    context.bindInput()
    input.fillIfEmpty("hold synthetic turn for an older edit", attachments: [])
    wait("准备启动合成活跃轮次") { context.submission().canSubmitDraft }
    context.send()
    wait("原生轮次仍在运行且可以向前翻页") {
        if store.isGenerating, store.conversationStatus.usage.sessionTokens == 4_824 {
            return store.olderHistory?.enabled == true && store.olderHistory?.automatic == true
        }
        store.checkAccess.pollProjection()
        return false
    }
    let liveIDs = Set(store.transcript.rows.map { $0.message.id })
    store.loadOlderHistory()
    func earlierEditable() -> String? {
        store.transcript.rows.lazy.map { $0.message.id }.first {
            !liveIDs.contains($0) && store.editability(of: $0) != nil
        }
    }
    wait("活动 Codex 会话应能加载并编辑旧页") { earlierEditable() != nil }
    let old = earlierEditable()!
    precondition(store.conversationStatus.usage.tokensComplete && store.conversationStatus.usage.sessionTokens == 4_824)
    tab.edit(messageID: old)
    wait("编辑器打开并取得完整版本") {
        tab.editing != nil && store.editability(of: old)?.revision != nil && store.message(id: old) != nil
    }
    wait("原生轮次仍在运行时已取得旧页编辑版本") {
        store.isGenerating && store.editability(of: old)?.inPlace == true
    }
    let attachment = home.appendingPathComponent("window-edit-note.txt")
    try! Data("window edit attachment".utf8).write(to: attachment)
    let previousGeneration = try! reopened.snapshot(runtimeID: runtimeID, conversationID: conversationID).snapshot!.cursor.generation
    guard let edit = tab.editing else { preconditionFailure("旧页编辑器已关闭") }
    edit.choosePlacement(.inPlace)
    edit.target.chooseModel(selection)
    edit.target.chooseEffort("high")
    edit.editor.restoreSavedDraft(.init(text: "edit the older page", attachments: [attachment]))
    wait("旧页编辑器可提交", detail: {
        "editability=\(String(describing: store.editability(of: old))) submitting=\(store.submissionInProgress) "
            + "next=\(String(describing: edit.next)) notice=\(edit.noticeText ?? "-") generating=\(store.isGenerating)"
    }) { edit.canSubmit || edit.failure != nil }
    precondition(edit.canSubmit, edit.noticeText ?? "旧页编辑不可用")
    edit.send(in: window)
    wait("等待原地替换回执") { tab.editing == nil || edit.failure != nil || edit.confirmationRevision != nil }
    precondition(tab.editing == nil && edit.failure == nil, edit.noticeText ?? "替换未完成")
    wait("原生会话收到替换消息") {
        guard let wire = try? String(contentsOf: fixture.appendingPathComponent("prompts.json"), encoding: .utf8) else { return false }
        return wire.contains("edit the older page") && wire.contains(attachment.lastPathComponent)
    }
    wait("编辑替换使旧窗口失效并安装新轮次") {
        guard let snapshot = try? reopened.snapshot(runtimeID: runtimeID, conversationID: conversationID).snapshot else { return false }
        return snapshot.cursor.generation != previousGeneration && snapshot.messageIds.contains("native-user-403")
            && !snapshot.messageIds.contains(old) && !snapshot.messageIds.contains("native-user-402")
    }
    tab.close()
    try! reopened.close(mode: .stoppingWork)
    FileHandle.standardError.write(Data("PASS Mac Codex window: restored native request after reopening and replaced an older-page message\n".utf8))
    exit(0)
}
#endif
