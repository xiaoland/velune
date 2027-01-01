#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func checkWindowReviewRegressions(manager: WorkspaceWindows, application: DeviceStore, home: URL) -> Bool {
    var passed = true
    func check(_ number: Int, _ condition: Bool, _ description: String) {
        if !condition { passed = false }
        FileHandle.standardError.write(Data("\(condition ? "PASS" : "FAIL") review #\(number) \(description)\n".utf8))
    }
    let path = home.appendingPathComponent("window-review-attachment.txt")
    try! Data("window review fixture".utf8).write(to: path)
    let managerWindow = manager.open(.workspace)!
    let draft = Conversation(id: ConversationStore.legacyNewConversationID, title: "Review draft",
        updatedAtUnixMs: nil, runtimeID: "sample-instance", cwd: nil, canRename: false, canDelete: false)
    let initial = ConversationTab(store: ConversationStore(device: application), start: .restoreDraft(draft))
    managerWindow.model.insertTab(initial)
    managerWindow.model.composer(for: initial).fillIfEmpty("NAMED DRAFT", attachments: [path])
    managerWindow.model.saveWindow(named: "Review original", asCopy: false)
    let originalID = managerWindow.model.namedWindow!.id
    managerWindow.model.saveWindow(named: "Review copy", asCopy: true)
    let copyID = managerWindow.model.namedWindow!.id
    managerWindow.window!.close()
    let original = manager.openNamed(originalID)!, copy = manager.openNamed(copyID)!
    let originalInput = original.model.composer(for: original.model.focused)
    let copyInput = copy.model.composer(for: copy.model.focused)
    check(1, originalInput.submission == "NAMED DRAFT" && originalInput.attachments == [path]
          && copyInput.submission == "NAMED DRAFT" && copyInput.attachments == [path]
          && original.model.focused.id != copy.model.focused.id, "两个命名记录重开后，原标签各自找回正文和附件")
    original.window!.close()
    copy.window!.close()
    manager.deleteNamed(originalID)
    manager.deleteNamed(copyID)

    let device = DeviceStore.preview()
    let runtime = "sample-instance", otherRuntime = "sample-review"
    func window() -> ConversationWindowModel {
        let window = ConversationWindowModel(application: device, kind: .workspace)
        window.start(.open(WindowSeed()))
        return window
    }
    func choice(_ model: String, runtime: String = "sample-instance") -> WindowExecutionChoice {
        WindowExecutionChoice(peerID: nil, runtimeID: runtime, choice: TurnChoice(model: .managed(modelRecordKey: model)),
                              project: nil, temporary: false)
    }
    let left = window(), right = window()
    let m1 = choice("sample-model"), m2 = choice("review-m2"), other = choice("sample-model", runtime: otherRuntime)
    func setApplication(_ value: WindowExecutionChoice) {
        let event = beginComposerExecutionEvent(peerId: value.peerID, runtimeId: value.runtimeID)
        device.recordApplicationExecution(RuntimeComposerChoices(runtimeId: value.runtimeID, runtimeType: .pi,
            lastChosen: value.choice!), event: event)
    }
    setApplication(m2)
    let background = left.openNewConversationTab(device: device, runtimeID: runtime)!
    background.store.windowExecutionChoice = m1
    let foreground = left.openNewConversationTab(device: device, runtimeID: runtime)!
    left.selectTab(foreground.id)
    let restored = windowFrom(left.savedLayout)
    let idle = restored.conversationTabs.first { $0.id == background.id }!
    let unopened = !idle.store.isUnsentConversation
    let restoredAgain = windowFrom(restored.savedLayout)
    restoredAgain.selectTab(background.id)
    check(2, unopened && restoredAgain.focused.store.windowExecutionChoice == m1
          && restoredAgain.focused.store.nextTurn?.model == m1.choice?.model, "草稿两次恢复之间保持未激活，重开仍按快照执行")

    let switching = right.openNewConversationTab(device: device, runtimeID: runtime)!
    setApplication(other)
    switching.store.noteExecutionEdit(runtimeID: otherRuntime, waitForPlan: true)
    let waiting = right.executionHistory.choice == nil
    switching.store.selectComposerRuntime(otherRuntime)
    setApplication(choice("review-m2", runtime: otherRuntime))
    let pinned = right.openNewConversationTab()!
    check(3, waiting && right.executionHistory.choice?.runtimeID == otherRuntime
          && pinned.store.nextTurn?.model == other.choice?.model, "迟到的对应计划固定路由的执行值，后续应用默认值独立")

    _ = left.executionHistory.record(m1, event: beginComposerExecutionEvent(peerId: nil, runtimeId: runtime))
    left.focused.store.selectConversation(id: "sample-0")
    left.createConversation(in: .runtime(runtimeId: runtime))
    let matching = left.focused.store.nextTurn?.model == m1.choice?.model
    left.focused.store.selectConversation(id: "sample-0")
    left.createConversation(in: .runtime(runtimeId: otherRuntime))
    check(4, matching && left.focused.store.nextTurn?.runtimeId == otherRuntime
          && left.focused.store.nextTurn?.model == m2.choice?.model, "同代理分组继承窗口执行值，其他分组按目标回退")

    let created = left.openNewConversationTab(device: device, runtimeID: runtime)!
    if let plan = created.store.nextTurn, plan.model == m1.choice?.model {
        let ticket = ConversationStore.SendProjectionTicket(scope: created.store.checkAccess.projectionScope(),
            onCreated: created.store.executionConfirmation(plan, submission: "submission:review-5", input: nil))
        let edited = left.openNewConversationTab(device: device, runtimeID: runtime)!
        let otherTab = right.openNewConversationTab(device: device, runtimeID: otherRuntime)!
        edited.store.changeComposerChoice(.model(selection: m2.choice?.model))
        otherTab.store.changeComposerChoice(.model(selection: other.choice?.model))
        ticket.consumeCreated(ConversationSummary(id: "synthetic-review-5", title: .native("review"), updatedAtUnixMs: nil,
            createdAtUnixMs: nil, runtimeId: runtime, cwd: nil, canRename: false, canDelete: false, parentConversationId: nil, nativeReadState: nil), promoted: true)
        check(5, left.executionHistory.choice?.choice?.model == m2.choice?.model
              && device.applicationExecutionChoice(runtime)?.lastChosen.model == m2.choice?.model
              && device.applicationExecutionChoice(otherRuntime)?.lastChosen.model == other.choice?.model,
              "同窗手选胜过迟到创建确认，应用按设备和代理独立记录")
        let recoveryWindow = window()
        let recovery = recoveryWindow.openNewConversationTab(device: device, runtimeID: runtime)!
        let input = recoveryWindow.composer(for: recovery)
        let submission = "submission:review-6"
        _ = recovery.store.executionConfirmation(plan, submission: submission, input: input)
        let mirrorHistory = right.executionHistory.choice
        otherTab.store.followComposerCreation(ComposerCreation(inputId: input.id.uuidString.lowercased(), ownerId: device.composerInputs.ownerID!,
            runtimeId: runtime, conversationId: "synthetic-review-6", revision: 1, submissionId: submission))
        check(6, recoveryWindow.executionHistory.choice?.choice?.model == m1.choice?.model && right.executionHistory.choice == mirrorHistory,
              "其他窗口先观察目录晋升也只确认发起窗口的提交")
    } else {
        check(5, false, "检查夹具必须准备可提交的首轮计划")
        check(6, false, "检查夹具必须准备可提交的首轮计划")
    }

    let knownID = UUID().uuidString
    let persisted = ConversationWindowModel(application: application, kind: .workspace)
    persisted.start(.open(WindowSeed()))
    persisted.listBrowser.grouping = .project
    _ = persisted.executionHistory.record(m1, event: beginComposerExecutionEvent(peerId: nil, runtimeId: runtime))
    application.windowWorkspaceJournal.save(persisted.savedLayout, id: knownID)
    application.windowWorkspaceJournal.flush()
    let exact = ConversationWindowModel(application: application, kind: .workspace)
    exact.start(.reopen(id: knownID))
    let nextDefaults = ConversationWindowModel(application: application, kind: .workspace)
    nextDefaults.listBrowser.grouping = .runtime
    let fallback = ConversationWindowModel(application: application, kind: .workspace)
    let listAtLaunch = fallback.aggregated.listIntent
    fallback.start(.resumeWorkspace())
    check(7, exact.executionHistory.choice == m1 && exact.listBrowser.grouping == .project
          && fallback.executionHistory.choice == nil && fallback.aggregated.listIntent == listAtLaunch
          && fallback.listBrowser.grouping == .runtime && fallback.savedLayout.panes == exact.savedLayout.panes,
          "原窗口身份恢复意图，最近布局兜底保留新窗口初值")

    let listDefaults = window()
    listDefaults.listBrowser.grouping = .runtime
    listDefaults.listBrowser.groupSort = .activity
    let a = window(), b = window()
    a.listBrowser.grouping = .project
    b.listBrowser.groupSort = .manual
    a.aggregated.setForkCollapsed("review-fork-a", true)
    b.aggregated.setForkCollapsed("review-fork-b", true)
    let c = window()
    check(8, a.listBrowser.grouping == .project && a.listBrowser.groupSort == .activity
          && b.listBrowser.grouping != .project && b.listBrowser.groupSort == .manual
          && c.listBrowser.grouping == .project && c.listBrowser.groupSort == .manual
          && Set(c.aggregated.listIntent.collapsedForks ?? []) == ["review-fork-a", "review-fork-b"],
          "两个窗口各改一项时，第三窗初值合并字段和分叉变更")

    let peer = DeviceStore.preview(peerID: "review-peer")
    let list = window().aggregated
    let local = AggregatedListModel.Device(peerID: nil, store: device, name: "Local")
    let remote = AggregatedListModel.Device(peerID: peer.peerID, store: peer, name: "Remote")
    list.updateDevices([local, remote])
    list.setFilter(.peer("review-peer"))
    list.updateDevices([local], pairedPeers: ["review-peer"])
    let keepsOffline = list.filter == .peer("review-peer")
    list.updateDevices([local, remote], pairedPeers: ["review-peer"])
    let savedFilter = list.listIntent
    list.updateDevices([local], pairedPeers: [])
    let unpaired = list.filter == .all
    list.restoreIntent(savedFilter)
    check(9, keepsOffline && unpaired && list.filter == .all && list.listIntent.filter == "all", "设备暂时离线保留筛选，解除配对后恢复全部设备")
    return passed

    func windowFrom(_ saved: SavedWindowLayout) -> ConversationWindowModel {
        let instance = ConversationWindowModel(application: device, kind: .workspace)
        instance.start(.reopen(id: UUID().uuidString), scene: saved)
        return instance
    }
}
#endif
