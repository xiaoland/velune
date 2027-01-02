#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

@MainActor private func claudeContinuationExperienceChecks(home: URL, editing: Bool) -> Never {
    let action = editing ? "compact-edit" : "fork-send"
    func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("FAIL Claude \(action): \(message)\n".utf8))
        exit(1)
    }
    func settle() {
        RunLoop.main.run(until: Date().addingTimeInterval(0.025))
        guard NSApp.activationPolicy() == .prohibited, !NSApp.isActive,
              NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier,
              NSApp.windows.allSatisfy({ !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow }) else {
            fail("离屏操作触及桌面焦点")
        }
    }
    func until(_ ready: () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(12)
        while !ready(), Date() < deadline { settle() }
        return ready()
    }
    do {
        let privateRoot = home.deletingLastPathComponent().standardizedFileURL.resolvingSymlinksInPath()
        let context = MacExecutionContext.admitted
        let stateDirectory = context.stateDirectory.resolvingSymlinksInPath()
        guard context.isDevelopment, stateDirectory.path == privateRoot.appendingPathComponent("state", isDirectory: true).path,
              let osHome = context.harnessUserHome?.resolvingSymlinksInPath().path,
              osHome == stateDirectory.appendingPathComponent("harness-user", isDirectory: true).path else {
            fail("需要独立合成状态目录和 HOME")
        }
        let data = try Data(contentsOf: home.appendingPathComponent("fixture.json"))
        guard let fixture = try JSONSerialization.jsonObject(with: data) as? [String: String],
              let binary = fixture["binary"], let directory = fixture["agentDirectory"],
              let sourceID = fixture["sourceID"], let userID = fixture["userID"],
              let endpoint = fixture["endpoint"], endpoint.hasPrefix("http://127.0.0.1:"),
              URL(fileURLWithPath: directory, isDirectory: true).resolvingSymlinksInPath().path == privateRoot.appendingPathComponent("claude", isDirectory: true).path else {
            fail("合成会话配置缺失")
        }
        let transport = Transport(stateDirectory: stateDirectory, resourcesDirectory: Bundle.main.resourceURL!)
        let runtimeID = "claude-check"
        let instance = RuntimeInstance(enabled: true, id: runtimeID, name: "Claude Code", typeId: .claudeCode,
            gatewayId: "default", settings: ["binary": binary, "agentDir": directory])
        _ = try transport.upsertRuntime(instance, execution: RuntimeExecution(transport: .local,
            home: .existing(path: osHome), remoteResourcesDirectory: nil))
        let gateway = try transport.saveProvider(gatewayID: "default", provider: ProviderDraft(
            id: "fork-loopback", name: "Synthetic loopback", protocol: .messages, endpoint: endpoint,
            executionBackend: .http, requestProfile: .native, authenticationSource: .apiKey, quotaSource: .none,
            models: [ProviderModel(recordKey: "", providerModelId: "claude-sonnet-4-6", nickname: "Synthetic model", contextWindow: 8192, maxOutputTokens: 4096)],
            quotaLimits: [], codexClientVersion: nil), authenticationEdit: .setApiKey(value: "synthetic"))
        guard let modelKey = gateway.gateways.flatMap(\.providers).first(where: { $0.id == "fork-loopback" })?.models.first?.recordKey else {
            fail("回环模型未保存")
        }
        let device = DeviceStore(transport: transport)
        device.start()
        guard until({ device.enabledRuntimeInstances.contains { $0.id == runtimeID } }) else {
            fail("已配置的 Claude 运行时未出现在设备列表")
        }
        let workspace = ConversationWindowModel(application: device, kind: .workspace)
        let source = workspace.focused
        source.store.start(.open(sourceID))
        let choice = ModelSelection.managed(modelRecordKey: modelKey)
        if editing {
            func textVisible(_ text: String) -> Bool {
                source.store.transcript.rows.contains { $0.message.blocks.contains(.text(text: text)) }
            }
            guard until({ source.store.loadedConversationID == sourceID && source.store.editability(of: userID)?.inPlace == true }),
                  textVisible("old edit prompt"), textVisible("later prompt after compact") else {
                fail("压缩前的旧消息或压缩后的历史未加载")
            }
            source.edit(messageID: userID)
            guard let edit = source.editing, edit.placement == .inPlace else { fail("未打开原地替换编辑器") }
            edit.target.chooseModel(choice)
            let controller = edit.editorController(window: workspace, source: source)
            let host = controller.view
            let window = OffscreenMessageEditorWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 300),
                styleMask: [.borderless], backing: .buffered, defer: true)
            defer { withExtendedLifetime(window) {} }
            window.isReleasedWhenClosed = false
            window.isRestorable = false
            window.contentViewController = controller
            window.setContentSize(NSSize(width: 560, height: 300))
            host.layoutSubtreeIfNeeded()
            guard until({ edit.editor.textView?.isEditable == true }), let editor = edit.editor.textView,
                  editor.string == "old edit prompt" else { fail("原生编辑器未载入原消息") }
            let replacement = "edited historical message"
            editor.insertText(replacement, replacementRange: NSRange(location: 0, length: (editor.string as NSString).length))
            guard edit.editor.submission == replacement else { fail("原生编辑器没有提交修改后的正文") }
            guard until({ edit.canSubmit }) else { fail(edit.noticeText ?? "编辑器禁止提交") }
            edit.send(in: workspace)
            guard until({ source.store.checkAccess.pollProjection(); return edit.failure != nil || (source.editing == nil && textVisible("edited reply received")) }),
                  edit.failure == nil else { fail(edit.failure ?? "编辑提交后未收到 Claude 回复") }
            guard source.store.loadedConversationID == sourceID, workspace.focused.id == source.id else {
                fail("原地提交切换了标签或会话 ID")
            }
            let missing = ["oldest fork prompt", "oldest fork reply", replacement].filter { !textVisible($0) }
            let retained = ["old edit prompt", "old edit reply", "retained later prompt", "later prompt after compact"].filter { textVisible($0) }
            guard missing.isEmpty, retained.isEmpty else { fail("替换后的历史不完整，缺少 \(missing)，仍保留 \(retained)") }
            settle()
            try transport.close(mode: .stoppingWork)
            print("PASS Claude compact-edit: original conversation retained, discarded history replaced, Claude reply received")
            exit(0)
        }
        guard until({ source.store.loadedConversationID == sourceID && source.store.canFork && source.store.message(id: userID) != nil }) else {
            fail("旧轮次未提供分叉入口")
        }
        let originalText = source.store.transcript.rows.map(\.id)
        source.store.forkConversation(through: userID) { workspace.openFork(adopting: $0, device: device, opening: .newTab) }
        guard until({ workspace.focused.id != source.id && workspace.focused.store.nextTurn != nil }),
              let targetID = workspace.focused.store.loadedConversationID, targetID != sourceID else {
            fail("分叉未打开独立标签页")
        }
        let tab = workspace.focused
        let store = tab.store
        guard store.selectedConversationTitle?.hasSuffix(" (1)") == true else { fail("分叉首次打开时缺少数字后缀") }
        let input = workspace.composer(for: tab)
        workspace.composerContext(for: tab).selectModel(choice)
        guard until({ workspace.composerContext(for: tab).chosenModel == choice && store.draftEditable }) else {
            fail("分叉输入不可编辑 \(store.inputAccess)")
        }
        let composer = ComposerViewController(store: store, model: input, layout: workspace,
            send: { workspace.composerContext(for: tab).send() }, steer: {},
            submission: { workspace.composerContext(for: tab).submission() }, resume: {}, inputTab: tab)
        let bounds = NSRect(x: 0, y: 0, width: 620, height: 180)
        let host = composer.view
        host.appearance = NSAppearance(named: .aqua)
        let window = OffscreenMessageEditorWindow(contentRect: bounds, styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.contentViewController = composer
        window.setContentSize(bounds.size)
        host.layoutSubtreeIfNeeded()
        guard until({ input.textView != nil }), let editor = input.textView, editor.isEditable else { fail("原生 Composer 输入框只读") }
        let prompt = "first message after fork"
        editor.insertText(prompt, replacementRange: NSRange(location: 0, length: 0))
        guard input.submission == prompt,
              until({ workspace.composerContext(for: tab).submission().canSubmitDraft }) else {
            fail("Composer 禁止发送 \(store.inputAccess) \(workspace.composerContext(for: tab).inputIssue ?? "")")
        }
        host.layoutSubtreeIfNeeded()
        if let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) {
            host.cacheDisplay(in: host.bounds, to: bitmap)
            try bitmap.representation(using: .png, properties: [:])?.write(to: home.appendingPathComponent("fork-ready.png"))
        }
        let sourceBefore = source.store.loadedConversationID
        workspace.composerContext(for: tab).send()
        guard until({ store.checkAccess.pollProjection(); return !store.inputSubmissionAllowed || store.transcript.rows.contains { row in
            row.message.blocks.contains(.text(text: "fork reply received"))
        } }), store.inputSubmissionAllowed else { fail("首次发送后未收到回复 \(store.inputAccess) \(store.device.problems.first?.detail ?? "")") }
        guard store.loadedConversationID == targetID, source.store.loadedConversationID == sourceBefore,
              source.store.transcript.rows.map(\.id) == originalText else { fail("分叉发送改变了原标签页") }
        settle()
        try transport.close(mode: .stoppingWork)
        print("PASS Claude fork-send: original tab preserved, new native editor editable, first submission received a Claude reply")
        exit(0)
    } catch { fail(error.localizedDescription) }
}

@MainActor private func forkExperienceChecks(home: URL) {
    ConversationStore.checkConcurrentForkDispatch(home: home)
    let local = DeviceStore.preview()
    let source = DeviceStore.preview(peerID: "synthetic-fork-peer")
    let window = ConversationWindowModel(application: local, kind: .workspace)
    let title = "Synthetic conversation whose descriptive title is too wide for a tab (123)"
    let summary = ConversationSummary(id: "synthetic-fork", title: .native(title), updatedAtUnixMs: nil,
        createdAtUnixMs: nil, runtimeId: "sample-instance", cwd: nil, canRename: true, canDelete: true,
        parentConversationId: nil, nativeReadState: nil)
    let messages = [DeliveredMessage(id: "u", role: .user, blocks: [.text(text: "Synthetic request")]),
                    DeliveredMessage(id: "a", role: .assistant, blocks: [.text(text: "Synthetic reply")])]
    let identities = messages.map { TranscriptMessageIdentity(id: $0.id, messageId: $0.id) }
    let items = messages.map { TranscriptItem.message(id: $0.id, messageId: $0.id) }
    let result = SnapshotResult(snapshot: DeliveredSnapshot(cursor: .init(generation: 1, sequence: 1), base: nil,
        messageIds: messages.map(\.id), messages: messages, conversation: summary,
        contextRuntimeId: "sample-instance", resourceId: nil, modelRecordKey: nil, runState: .idle,
        transcriptTurns: [], usage: .init(), transcriptItems: items, transcriptOutline: [],
        transcriptMessageIdentities: identities, messageIdentityConfirmations: [], pendingInteractions: [],
        actions: .init(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true),
        followUp: .init(), subAgents: [], collaborators: []))
    let defaults = UserDefaults.standard
    let originalPreferences = defaults.volatileDomain(forName: UserDefaults.argumentDomain)
    defer { defaults.setVolatileDomain(originalPreferences, forName: UserDefaults.argumentDomain) }
    func openingPreference(_ value: String?) {
        var preferences = originalPreferences
        preferences["forkConversationOpening"] = value
        defaults.setVolatileDomain(preferences, forName: UserDefaults.argumentDomain)
    }
    for (preference, shownTitle, truncation): (String?, String, NSLineBreakMode) in [
        (nil, "Long ordinary conversation", .byTruncatingTail),
        ("unknown-placement", "Long conversation (2b)", .byTruncatingTail),
        ("newTab", title, .byTruncatingMiddle),
    ] {
        openingPreference(preference)
        precondition(defaults.string(forKey: "forkConversationOpening") == preference)
        var snapshot = result.snapshot!
        if preference != "newTab" { snapshot.conversation.id = "fork-" + (preference ?? "default") }
        snapshot.conversation.title = .native(shownTitle)
        let before = window.tabCount, originalTab = window.focused.id
        window.openFork(adopting: SnapshotResult(snapshot: snapshot), device: source)
        precondition(window.tabCount == before + 1 && window.focused.id != originalTab && window.layout.paneIDs.count == 1
                     && window.allTabs.contains { $0.id == originalTab })
        let item = TabItemView(tab: window.focused, bar: nil, model: window)
        item.refresh()
        let label = item.subviews.compactMap { $0 as? NSTextField }.first
        precondition(label?.lineBreakMode == truncation && label?.stringValue == shownTitle && item.toolTip == shownTitle)
    }
    let store = window.focused.store
    precondition(store.device === source && store.device !== local, "fork 必须留在发起设备")
    precondition(store.loadedConversationID == "synthetic-fork" && !store.isLoading)
    precondition(store.nextTurn != nil, "接收快照后立即提供执行配置，不等待列表扫描")
    store.selectComposerRuntime("sample-review")
    precondition(store.nextTurnAgentID == "sample-review", "新分支可立即更改执行运行时")
    store.selectComposerRuntime("sample-instance")
    store.changeComposerChoice(.model(selection: .native(providerId: "sample", modelId: "sample-native")))
    store.changeComposerChoice(.effort(level: "high"))
    precondition(store.nextTurn?.choice.effort == "high",
                 "新分支可立即更改推理配置：计划 \(String(describing: store.nextTurn))，保留选择 \(store.keptComposerChoices)")

    let split = ConversationWindowModel(application: local, kind: .workspace)
    let originalPane = split.focusedPaneID
    openingPreference("rightSplit")
    split.openFork(adopting: result, device: source)
    precondition(split.layout.paneIDs == [originalPane, split.focusedPaneID] && split.tabCount == 2)
    precondition(split.focused.store.device === source && split.focused.title == title)
    split.focused.store.close()

    let sourceWindow = ConversationWindowModel(application: local, kind: .workspace)
    let sourceTab = sourceWindow.focused.id
    var openedWindow: ConversationWindowModel?
    sourceWindow.openWorkspaceWindow = { kind, seed, _ in
        precondition(kind == .single && seed.device == source.peerID && seed.tab != nil)
        let model = ConversationWindowModel(application: source, kind: kind)
        model.start(.open(seed))
        openedWindow = model
    }
    openingPreference("newWindow")
    sourceWindow.openFork(adopting: result, device: source)
    precondition(sourceWindow.tabCount == 1 && sourceWindow.focused.id == sourceTab)
    precondition(openedWindow?.focused.store.device === source && openedWindow?.focused.title == title)
    precondition(openedWindow?.focused.store.nextTurn != nil)
    openedWindow?.focused.store.close()
    store.checkAccess.isForking = true
    let controller = ConversationDetailViewController(window: window, tab: window.focused)
    let view = controller.view
    let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 720, height: 420),
                        styleMask: [.borderless], backing: .buffered, defer: false)
    host.contentViewController = controller
    host.setContentSize(NSSize(width: 720, height: 420))
    view.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { fatalError("无法绘制 fork 加载态") }
    view.cacheDisplay(in: view.bounds, to: bitmap)
    try! bitmap.representation(using: .png, properties: [:])!.write(to: home.appendingPathComponent("fork-loading.png"))
    store.close()
    FileHandle.standardError.write(Data("PASS fork: tab, right split and new window preserve the source and adopt the named snapshot on its execution device; composer is ready immediately\n".utf8))
    delayedForkPlacementChecks(adopting: result, application: local, device: source)
}

@MainActor private func delayedForkPlacementChecks(adopting result: SnapshotResult, application: DeviceStore, device: DeviceStore) {
    for opening in [ForkConversationOpening.newTab, .rightSplit] {
        let window = ConversationWindowModel(application: application, kind: .workspace)
        let source = window.focused.id, sourcePane = window.focusedPaneID
        let sibling = ConversationTab(activeStore: ConversationStore(device: application))
        window.insertTab(sibling)
        window.split(.horizontal)
        let otherPane = window.focusedPaneID
        window.selectTab(source)
        let receive = { (receipt: SnapshotResult) in
            window.openFork(adopting: receipt, device: device, from: source, opening: opening)
        }
        window.selectTab(sibling.id)
        window.focus(otherPane)
        receive(result)
        let fork = window.focused.id
        if opening == .newTab {
            precondition(window.focusedPaneID == sourcePane &&
                         window.pane(holding: source)?.tabs.map(\.id) == [source, fork, sibling.id],
                         "新标签应在发起标签后打开，即使切换了显示的标签和聚焦分栏")
        } else {
            precondition(window.layout.paneIDs == [sourcePane, window.focusedPaneID, otherPane],
                         "新分栏应紧邻发起分栏右侧，即使聚焦已移到另一栏")
        }
        window.focus(otherPane)
        receive(result)
        precondition(window.tabCount == 4 && window.focused.id == fork, "重复回执应选择已经打开的分叉")
        window.focused.store.close()
    }
    print("PASS fork placement: delayed tab and split receipts follow the source; duplicate results select the existing tab")
}

@MainActor private func checkLinkedFileReader() {
    // A link deep into a file must actually show the marked line on opening.
    let prefix = String(repeating: "🌱 这是示例代码\n", count: 164)
    let body = prefix + "let value = 42\n" + String(repeating: "下一行\n", count: 80)
    let target = (body as NSString).range(of: "let value = 42")
    let page = LinkedFilePage(index: 1, count: 3, text: body, line: 165,
                              highlightStart: UInt32(target.location), highlightLength: UInt32(target.length))
    let frame = NSRect(x: 0, y: 0, width: 620, height: 420)
    let host = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
    host.isReleasedWhenClosed = false
    let scroll = LinkedFileTextView.make(page)
    scroll.frame = frame
    host.contentView = scroll
    scroll.layoutSubtreeIfNeeded()
    LinkedFileTextView.reveal(page, in: scroll)
    guard let text = scroll.documentView as? NSTextView, let layout = text.layoutManager, let container = text.textContainer else {
        preconditionFailure("未显示远程文件")
    }
    precondition(text.isSelectable && !text.isEditable && text.string == body)
    precondition(text.textStorage?.attribute(.backgroundColor, at: target.location, effectiveRange: nil) != nil)
    let glyphs = layout.glyphRange(forCharacterRange: target, actualCharacterRange: nil)
    let bounds = layout.boundingRect(forGlyphRange: glyphs, in: container).offsetBy(dx: text.textContainerOrigin.x, dy: text.textContainerOrigin.y)
    precondition(text.visibleRect.intersects(bounds), "标记的行应位于当前可见区域")
    precondition(!host.isVisible && !host.isKeyWindow)
    host.close()
    print("PASS linked file: selectable read-only text and the highlighted line are visible")
}

@MainActor private func checkAgentFileLocations(home: URL) throws {
    func wait(_ step: String, _ ready: () -> Bool) {
        let end = Date().addingTimeInterval(15)
        while !ready(), Date() < end { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(ready(), step)
    }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let work = home.appendingPathComponent("project", isDirectory: true)
    let agent = home.appendingPathComponent("agent", isDirectory: true)
    try FileManager.default.createDirectory(at: work, withIntermediateDirectories: true)
    try FileManager.default.createDirectory(at: agent, withIntermediateDirectories: true)
    let document = work.appendingPathComponent("document with space.md")
    try Data("synthetic file".utf8).write(to: document)
    let runtimeID = "synthetic-files"
    let session = agent.appendingPathComponent("session.jsonl")
    try Data().write(to: session)
    let piHistory = """
    import json, pathlib, sys, time
    agent = pathlib.Path(__file__).parent
    path = str(agent / "session.jsonl")
    cwd = str(agent.parent / "project")
    modified = int(time.time() * 1000)
    summary = {"path":path,"sessionId":"synthetic","cwd":cwd,"name":"合成文档","modifiedUnixMs":modified}
    if "--inspect-session" in sys.argv:
        assert sys.argv[sys.argv.index("--inspect-session")+1] == path, sys.argv
        reply = {"summary":summary,"cwd":cwd,"messages":[
            {"id":"pi:synthetic:prompt:0","role":"user","content":"显示合成文档"},
            {"id":"pi:synthetic:reply:0","role":"assistant","stopReason":"stop",
             "content":"[查看文档](document%20with%20space.md:20:3)"}
        ]}
    else:
        wanted = set(json.load(sys.stdin)["want"])
        sessions = [summary] if path in wanted or "pi-session:synthetic" in wanted else []
        reply = {"contractVersion":3,"files":[{"path":path,"sessionId":"synthetic","cwd":cwd,
            "size":"1","mtimeNs":"1","modifiedAtUnixMs":modified}],"sessions":sessions}
    print(json.dumps(reply))
    """
    try piHistory.write(to: agent.appendingPathComponent("pi_sessions.mjs"), atomically: true, encoding: .utf8)
    let transport = Transport(stateDirectory: home, resourcesDirectory: agent)
    defer { _ = try? transport.close() }
    for var entry in try transport.list().runtimeInstances where entry.enabled {
        entry.enabled = false
        _ = try transport.upsertRuntime(entry)
    }
    _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: runtimeID, name: "合成文件", typeId: .pi,
        gatewayId: "default", settings: ["binary": "/usr/bin/false", "nodeBinary": "/usr/bin/python3", "agentDir": agent.path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    // The Pi index has no initiator evidence. Unknown origins appear under All.
    var preferences = try transport.list().conversationBrowserPreferences
    preferences.initiator = .all
    _ = try transport.setConversationBrowserPreferences(preferences)
    let device = DeviceStore(transport: transport)
    device.start()
    let conversation = "\(runtimeID):pi-session:synthetic"
    wait("合成 Pi 会话应出现在会话列表中") { device.conversations.contains { $0.id == conversation } }
    let store = ConversationStore(device: device)
    store.start(.observeOnly)
    store.selectConversation(id: conversation)
    wait("合成转录应显示回复") { store.transcript.rows.contains { $0.message.role == .assistant } }
    var observed = false
    let table = TranscriptTableController()
    let scroll = table.view()
    scroll.setFrameSize(NSSize(width: 660, height: 420))
    table.update(TranscriptTableInput(conversationID: conversation,
        items: store.transcript.items(for: .conversation),
        revision: store.transcript.contentRevision, workStatus: nil, outlineCollapsed: false, outlineAnchorID: nil,
        bottomRequest: 0, jump: nil, followingChanged: { _ in }, outlineToggle: { _ in },
        loadPayloads: { _ in }, openConversation: { _ in }, openAgentURI: { _ in },
        openFile: { message, source in
            store.readTranscriptFile(message, source) { result in
                precondition((try? result.get().path) == document.path, "文件位置应来自消息工作目录，得到 \(result)")
                observed = true
            }
        }, openArtifact: { _ in }, editMessage: { _ in nil }, forkConversation: { _ in }, describeSettings: { _ in nil }))
    scroll.layoutSubtreeIfNeeded()
    let content = scroll.documentView!
    table.materializeVisibleRows(extra: content.bounds)
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    let linkView = descendants(content).compactMap { $0 as? NSTextView }.first { view in
        guard view.string.hasPrefix("查看文档"), let attributes = view.textStorage else { return false }
        return attributes.length > 0 && attributes.attribute(.link, at: 0, effectiveRange: nil) != nil
    }
    guard let linkView else { preconditionFailure("离屏转录应渲染合成文件链接") }
    let link = linkView.textStorage!.attribute(.link, at: 0, effectiveRange: nil)!
    precondition(table.textView(linkView, clickedOnLink: link, at: 0))
    wait("AppKit 链接应通过核心打开") { observed }
    let composer = ComposerModel()
    composer.attach(store)
    let editor = ComposerEditorController(model: composer)
    defer { withExtendedLifetime(editor) {} }
    let editorView = editor.scrollView
    editorView.setFrameSize(NSSize(width: 420, height: 120))
    editorView.layoutSubtreeIfNeeded()
    wait("离屏 Composer 应准备输入视图") { composer.textView != nil }
    let input = composer.textView!
    let query = "@document"
    let dismissed = ComposerModel()
    dismissed.attach(store)
    let otherEditor = ComposerEditorController(model: dismissed)
    let otherText = otherEditor.textView
    otherText.insertText(query, replacementRange: NSRange(location: 0, length: 0))
    otherText.setSelectedRange(NSRange(location: query.count, length: 0))
    dismissed.updateCompletion()
    precondition(dismissed.completion?.items.contains { $0.id == "status:loading" } == true)
    dismissed.detach(otherText)
    input.insertText(query, replacementRange: NSRange(location: 0, length: (input.string as NSString).length))
    input.setSelectedRange(NSRange(location: query.count, length: 0))
    composer.updateCompletion()
    wait("Composer 应返回代理工作目录中的文件") {
        composer.completion?.items.contains { $0.kind == .file && $0.title == "document with space.md" } == true
    }
    withExtendedLifetime(otherEditor) {
        precondition(dismissed.completion == nil, "共用的文件读取完成后不得重开已失焦编辑器的建议")
    }
    precondition(NSWorkspace.shared.frontmostApplication?.processIdentifier == front && !NSApp.isActive)
    store.close()

    let cloudState = home.appendingPathComponent("cloud-state", isDirectory: true)
    let resources = home.appendingPathComponent("cloud-resources", isDirectory: true)
    try FileManager.default.createDirectory(at: resources, withIntermediateDirectories: true)
    try document.path.write(to: resources.appendingPathComponent("same-path"), atomically: true, encoding: .utf8)
    let cloudHistory = """
    import json, pathlib, sys
    request = json.load(sys.stdin)
    path = pathlib.Path(__file__).with_name("same-path").read_text()
    summary = {"id":"cloud:space/session","runtimeId":"cloud","title":{"source":"native","text":"Synthetic cloud"}}
    op = request["operation"]
    if op == "list_active":
        result = {"activeConversationIds":[]}
    elif op == "list":
        result = {"conversations":[summary],"projects":[],"assignments":{}}
    else:
        assert op in ("read", "read_page"), request
        message = {"id":"cohub-assistant:reply","role":"assistant","completed":True,"blocks":[{"kind":"text","text":"[文件](<" + path + ">)"}]}
        result = {"summary":summary,"history":{"nativeId":"space/session","title":summary["title"],"messages":[message]}}
    print(json.dumps(result))
    """
    try cloudHistory.write(to: resources.appendingPathComponent("cohub_history.mjs"), atomically: true, encoding: .utf8)
    let cloud = Transport(stateDirectory: cloudState, resourcesDirectory: resources)
    defer { _ = try? cloud.close() }
    for var entry in try cloud.list().runtimeInstances where entry.enabled {
        entry.enabled = false
        _ = try cloud.upsertRuntime(entry)
    }
    _ = try cloud.upsertRuntime(RuntimeInstance(enabled: true, id: "cloud", name: "合成 Cohub", typeId: .cohub,
        gatewayId: "default", settings: ["binary": "/usr/bin/false", "nodeBinary": "/usr/bin/python3", "agentDir": cloudState.path]))
    let cloudPage = try cloud.readConversationTranscriptWindow(runtimeID: "cloud", conversationID: "cloud:space/session")!
    let cloudMessage = cloudPage.snapshot.messages.first!
    do {
        _ = try cloud.openTranscriptFile(runtimeID: "cloud", conversationID: "cloud:space/session",
            message: HistoryPageMessageReference(id: cloudMessage.id, stamp: cloudMessage.stamp),
            source: .link(href: document.path))
        preconditionFailure("Cohub 路径不能打开宿主的同名文件")
    } catch {
        precondition(AppProblem.failure(error).detail.contains("Cohub"), "Cohub 链接需要显示位置不可用的原因")
    }
    print("PASS agent files: AppKit link resolved through the core, Cohub path stayed isolated, and composer directory supplied candidates")
}

private struct ExpectedWorkspace: Codable {
    let paneOrder: [UUID]
    let tabs: [[UUID]]
    let selections: [UUID]
    let creationDirectories: [UUID: String]
}

@MainActor func messageExperienceChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    guard let path = ProcessInfo.processInfo.environment["VELUNE_EXPERIENCE_CHECK_HOME"], path.hasPrefix("/tmp/") else { fatalError("需要 /tmp 下的合成检查目录") }
    let home = URL(fileURLWithPath: path, isDirectory: true)
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    func wait(_ ready: () -> Bool) {
        let end = Date().addingTimeInterval(15)
        while !ready(), Date() < end { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        precondition(ready(), "合成检查超时")
    }
    if CommandLine.arguments.contains("--experience-fork-send-only") { claudeContinuationExperienceChecks(home: home, editing: false) }
    if CommandLine.arguments.contains("--experience-claude-compact-edit-only") { claudeContinuationExperienceChecks(home: home, editing: true) }
    if CommandLine.arguments.contains("--experience-window-lifecycle-only") {
        checkWorkspaceWindowLifecycle(home: home)
        workspaceRecoveryChecks(home: home)
        note("PASS workspace: secure AppKit restoration, window identity, layout, and recovery")
        exit(0)
    }
    if CommandLine.arguments.contains("--experience-sidebar-only") {
        sidebarActionsChecks(home: home)
        exit(0)
    }
    if CommandLine.arguments.contains("--experience-compaction-only") {
        compactionTranscriptChecks(home: home)
        exit(0)
    }
    if CommandLine.arguments.contains("--experience-runtime-resolution-only") { runtimeResolutionNativeChecks(home: home) }
    if CommandLine.arguments.contains("--experience-runtime-recovery-only") {
        runtimeRecoveryNativeChecks(home: home)
    }
    if let index = CommandLine.arguments.firstIndex(of: "--experience-file-links-only") {
        try! checkAgentFileLocations(home: home)
        checkLinkedFileReader()
        precondition(TranscriptFileLink.externalURL("https://example.com:8080/a:20")?.absoluteString == "https://example.com:8080/a:20")
        let segments = MarkdownAttributedRenderer.render("见 `/Users/example/document.md:20`。", typography: .current)
        guard case .prose(let rendered) = segments.first else { fatalError("missing prose") }
        let range = (rendered.string as NSString).range(of: "/Users/example/document.md:20")
        precondition(rendered.attribute(.link, at: range.location, effectiveRange: nil) as? String == "/Users/example/document.md:20")
        guard index + 1 < CommandLine.arguments.count else { fatalError("missing Markdown fixture path") }
        checkTranscriptMarkdown(fixtures: URL(fileURLWithPath: CommandLine.arguments[index + 1]))
        note("PASS source locations and shared transcript Markdown fixtures")
        exit(0)
    }
    if CommandLine.arguments.contains("--experience-fork-only") { forkExperienceChecks(home: home); exit(0) }
    if CommandLine.arguments.contains("--experience-drag-provider-only") { dragProviderChecks() }
    if CommandLine.arguments.contains("--experience-native-row-order-only") { TranscriptTableController.checkMaterializedRowOrder(); exit(0) }
    if CommandLine.arguments.contains("--experience-appearance-zoom-only") { appearanceZoomChecks(home: home) }
    AppearancePreferences.shared.load(home: home) { fatalError($0) }
    if CommandLine.arguments.contains("--experience-admission-only") { DeviceStore.checkBackgroundSubmissionAdmission(); exit(0) }
    if CommandLine.arguments.contains("--experience-message-editor-offscreen") { messageEditorOffscreenChecks(home: home) }
    if CommandLine.arguments.contains("--experience-runtime-editor-only") { runtimeEditorChecks(home: home) }
    if CommandLine.arguments.contains("--experience-model-auto-compaction-only") { modelAutoCompactionChecks(home: home) }
    func stamp(_ date: Date) -> Int64 { Int64(date.timeIntervalSince1970 * 1000) }
    if CommandLine.arguments.contains("--experience-navigation-only") {
        ConversationStore.checkOpeningCatalogAdmission()
        ConversationStore.checkColdOpeningRetryLifecycle(home: home)
        navigationTranscriptChecks(home: home)
    }
    if CommandLine.arguments.contains("--experience-typography-only") {
        let model = ComposerModel()
        let coordinator = ComposerEditorController(model: model)
        let editor = coordinator.textView
        model.fillIfEmpty("保留当前输入", attachments: [])
        editor.replace(model.submission)
        let undo = coordinator.undoManager(for: editor)!
        undo.beginUndoGrouping()
        editor.insertText("及撤销记录", replacementRange: NSRange(location: (editor.string as NSString).length, length: 0))
        undo.endUndoGrouping()
        let before = editor.string
        editor.setSelectedRange(NSRange(location: 2, length: 3))
        let size = editor.font!.pointSize
        AppearancePreferences.shared.values.messages = .extraLarge
        precondition(editor.string == before && editor.selectedRange() == NSRange(location: 2, length: 3))
        precondition(editor.font!.pointSize > size && undo.canUndo)
        undo.undo()
        precondition(editor.string == "保留当前输入" && model.submission == editor.string)
        precondition(!NSApp.isActive)
        let transcriptDelegate = TranscriptTableController()
        let chromeMessage = DeliveredMessage(id: "chrome", role: .assistant, timestampUnixMs: nil, blocks: [
            .text(text: "```swift\nlet size = 1\n```"),
            .file(path: "/tmp/velune-typography-合成.txt"),
        ])
        let activityCell = TranscriptCellView()
        let chromeCell = TranscriptCellView()
        func chromeFonts(activity: Bool) -> [CGFloat] {
            let content: TranscriptRowContent = activity
                ? .workStatus(.init(text: "正在处理", isLive: true))
                : .message(chromeMessage, .delivered(revision: 0, expanded: [], actions: nil))
            let layout = TranscriptRowLayout.make(content, rendered: activity ? nil : RenderedMessage(chromeMessage), width: 640, measurer: TextMeasurer())
            let cell = activity ? activityCell : chromeCell
            cell.frame = NSRect(x: 0, y: 0, width: 640, height: layout.height)
            cell.apply(layout, rowID: activity ? "activity" : "chrome", outlineToggle: nil, edit: nil, fork: nil, toggleHelp: nil, textDelegate: transcriptDelegate, openArtifact: { _ in }, toggle: { _ in })
            func descendants(_ root: NSView) -> [NSView] { [root] + root.subviews.flatMap(descendants) }
            return descendants(cell).compactMap { $0 as? NSTextField }.map { field in
                let attributes = field.attributedStringValue.length > 0 ? field.attributedStringValue.attributes(at: 0, effectiveRange: nil) : [:]
                return (attributes[.font] as? NSFont ?? field.font)?.pointSize ?? 0
            }.sorted()
        }
        AppearancePreferences.shared.values.messages = .standard
        AppearancePreferences.shared.values.ui = .standard
        let chromeBase = chromeFonts(activity: true) + chromeFonts(activity: false)
        AppearancePreferences.shared.values.messages = .extraLarge
        AppearancePreferences.shared.values.ui = .extraLarge
        let chromeLarge = chromeFonts(activity: true) + chromeFonts(activity: false)
        AppearancePreferences.shared.values.messages = .standard
        AppearancePreferences.shared.values.ui = .standard
        let chromeRestored = chromeFonts(activity: true) + chromeFonts(activity: false)
        precondition(chromeBase == chromeRestored && chromeBase.count == chromeLarge.count && !chromeBase.isEmpty, "转录静态标签字体必须随外观恢复默认")
        precondition(zip(chromeBase, chromeLarge).allSatisfy { $1 > $0 }, "转录静态标签字体必须随超大增大")
        note("PASS live typography: native composer text, selection and undo survive message font changes without recreating the editor")
        note("PASS transcript chrome typography: activity, attachment, code label and control fonts follow appearance changes on reused cells")
        exit(0)
    }
    let transport = Transport(stateDirectory: home.appendingPathComponent("application"), resourcesDirectory: Bundle.main.resourceURL!)
    try! transport.prepareForLaunch()
    MacNativePersistenceGate.open()
    let device = DeviceStore(transport: transport)
    let savedFile = home.appendingPathComponent("expected-window.json")
    if CommandLine.arguments.contains("--experience-reopen") {
        let expected = try! JSONDecoder().decode(ExpectedWorkspace.self, from: Data(contentsOf: savedFile))
        let restored = ConversationWindowModel(application: device, kind: .workspace)
        restored.start(.resumeWorkspace())
        let layout = restored.savedLayout
        precondition(layout.layout.split(at: [])?.axis == .horizontal && layout.layout.paneIDs == expected.paneOrder)
        precondition(expected.paneOrder.compactMap { layout.panes[$0]?.tabs } == expected.tabs)
        precondition(expected.paneOrder.compactMap { layout.panes[$0]?.selected } == expected.selections)
        precondition(restored.focusedPaneID == expected.paneOrder.last)
        precondition(layout.drafts?.compactMapValues { $0.target.cwd } == expected.creationDirectories)
        for (tab, directory) in expected.creationDirectories {
            restored.selectTab(tab)
            precondition(restored.focused.id == tab && restored.focused.store.loadedConversationWorkingDirectory == directory,
                         "重开后选择标签应恢复该标签独立的创建目录：\(directory)")
        }
        precondition(AppearancePreferences.shared.values.ui == .large && AppearancePreferences.shared.values.code == .extraLarge)
        note("PASS new process: editor groups, ordered tabs, selections, lazy creation targets and appearance restored")
        exit(0)
    }

    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = TimeZone(secondsFromGMT: 0)!
    let now = calendar.date(from: DateComponents(year: 2026, month: 11, day: 4, hour: 12))!
    precondition(MessageMetadata.time(stamp(now), now: now, calendar: calendar) == "12:00")
    precondition(MessageMetadata.time(stamp(calendar.date(byAdding: .day, value: -1, to: now)!), now: now, calendar: calendar) == "11-03 12:00")
    precondition(MessageMetadata.time(stamp(calendar.date(byAdding: .year, value: -1, to: now)!), now: now, calendar: calendar) == "2025-11-04 12:00")
    precondition(MessageMetadata.time(nil) == nil)
    note("PASS message action row: today, same year, previous year and missing native time")

    _ = try! transport.upsertRuntime(RuntimeInstance(enabled: true, id: "fixture", name: "Synthetic ACP", typeId: .acp, gatewayId: "default", settings: ["binary": "/usr/bin/true"]))
    device.start()
    wait { device.enabledRuntimeInstances.contains { $0.id == "fixture" } }
    let window = ConversationWindowModel(application: device, kind: .workspace)
    let identity = UUID().uuidString
    window.start(.resumeWorkspace(id: identity))
    func setDirectory(_ name: String) -> UUID {
        wait { window.focused.store.isUnsentConversation }
        window.focused.store.setUnsentWorkingDirectory("/tmp/" + name)
        return window.focused.id
    }
    let left = window.focusedPaneID
    let alpha = setDirectory("alpha")
    window.openInNewTab()
    let beta = setDirectory("beta")
    window.split(.horizontal)
    let right = window.focusedPaneID
    let gamma = setDirectory("gamma")
    window.openInNewTab()
    let delta = setDirectory("delta")
    window.tools.move(.composer, to: .docked(.bottom)); window.tools.collapse(.bottom)
    wait { device.windowWorkspaceJournal.restore(.exact(identity))?.panes.count == 2 }
    let saved = device.windowWorkspaceJournal.restore(.exact(identity))!
    let expected = ExpectedWorkspace(paneOrder: [left, right], tabs: [[alpha, beta], [gamma, delta]], selections: [beta, delta],
                                    creationDirectories: [alpha: "/tmp/alpha", beta: "/tmp/beta", gamma: "/tmp/gamma", delta: "/tmp/delta"])
    try! JSONEncoder().encode(expected).write(to: savedFile, options: .atomic)
    let single = ConversationWindowModel(application: device, kind: .single)
    single.start(.open(WindowSeed()))
    precondition(single.tools[.composer].place == .builtIn && single.tools[.composer].shown)
    single.persistWorkspace(); device.windowWorkspaceJournal.flush()
    let closedIdentity = UUID().uuidString
    let closing = ConversationWindowModel(application: device, kind: .single)
    precondition(!closing.acceptsWorkspacePersistence)
    closing.start(.reopen(id: closedIdentity))
    closing.persistWorkspace(); device.windowWorkspaceJournal.flush()
    let lastOpenLayout = device.windowWorkspaceJournal.restore(.exact(closedIdentity), kind: .single)!
    closing.noteWindowClosed()
    precondition(!closing.acceptsWorkspacePersistence)
    closing.tools.move(.outline, to: .docked(.right))
    precondition(closing.savedLayout != lastOpenLayout)
    closing.persistWorkspace(); device.windowWorkspaceJournal.flush()
    precondition(device.windowWorkspaceJournal.restore(.exact(closedIdentity), kind: .single) == lastOpenLayout,
                 "关闭后迟到的布局／草稿发布不得改写最后恢复点")
    closing.start(.reopen(id: closedIdentity))
    precondition(closing.acceptsWorkspacePersistence, "原生 scene 合法重用时可重新保存")
    closing.persistWorkspace(); device.windowWorkspaceJournal.flush()
    precondition(device.windowWorkspaceJournal.restore(.exact(closedIdentity), kind: .single) == closing.savedLayout)
    closing.noteWindowClosed()
    note("PASS closed window persistence: late publications preserve the last open recovery point; reopening re-enables writes")
    let firstSeed = WindowSeed(tab: single.focused.id)
    let firstSeeded = ConversationWindowModel(application: device, kind: .single)
    firstSeeded.start(.open(firstSeed), scene: single.savedLayout)
    firstSeeded.persistWorkspace()
    firstSeeded.noteWindowClosed()
    let keptSeed = WindowSeed(tab: closing.focused.id)
    let keptSeeded = ConversationWindowModel(application: device, kind: .single)
    keptSeeded.start(.open(keptSeed), scene: closing.savedLayout)
    keptSeeded.persistWorkspace(); device.windowWorkspaceJournal.flush()
    let keptLayout = keptSeeded.savedLayout
    let archivedSeed = try! JSONDecoder().decode(WindowSeed.self, from: JSONEncoder().encode(keptSeed))
    let coldSeeded = ConversationWindowModel(application: device, kind: .single)
    coldSeeded.start(.open(archivedSeed), scene: firstSeeded.savedLayout)
    precondition(coldSeeded.savedLayout.panes == keptLayout.panes && coldSeeded.savedLayout.tools == keptLayout.tools,
                 "恢复值仍指向保留的窗口；直接给出的已关闭窗口布局不能改变归属")
    precondition(device.windowWorkspaceJournal.restore(.exact(keptSeed.id.uuidString), kind: .single)?.panes == keptLayout.panes)
    let replacedStartingTab = ConversationWindowModel(application: device, kind: .single)
    replacedStartingTab.start(.open(WindowSeed(id: keptSeed.id, tab: UUID())), scene: firstSeeded.savedLayout)
    precondition(replacedStartingTab.savedLayout.panes == keptLayout.panes,
                 "canonical窗口身份仍可恢复已合法替换起始tab的布局")
    let legacyLayout = ConversationWindowModel(application: device, kind: .single).savedLayout
    let missingSeed = ConversationWindowModel(application: device, kind: .single)
    missingSeed.start(.open(WindowSeed(tab: UUID())), scene: firstSeeded.savedLayout)
    precondition(missingSeed.focused.store.reachingConversationID == nil,
                 "丢失handoff和恢复点时不得自动载入首个无关会话")
    note("PASS seeded window recovery: the seed's window name wins over a handed-in layout of another window; missing handoff stays blank")
    let draftSeed = WindowSeed(tab: legacyLayout.panes.values.first!.tabs[0])
    var draftLayout = legacyLayout
    let draftText = "恢复中的非空草稿\n保留执行前输入"
    draftLayout.composer = SavedComposerDraft(text: draftText, attachments: [])
    draftLayout.composerWorkspace = nil
    device.windowWorkspaceJournal.save(draftLayout, id: draftSeed.id.uuidString)
    device.windowWorkspaceJournal.flush()
    let firstDraftRestore = ConversationWindowModel(application: device, kind: .single)
    firstDraftRestore.start(.open(draftSeed))
    firstDraftRestore.noteWindowClosed()
    let afterDraftRestore = device.windowWorkspaceJournal.restore(.exact(draftSeed.id.uuidString), kind: .single)!
    precondition(afterDraftRestore.panes == draftLayout.panes,
                 "非空草稿的同步发布不能在替换pane前覆盖canonical恢复点")
    let secondDraftRestore = ConversationWindowModel(application: device, kind: .single)
    secondDraftRestore.start(.open(draftSeed))
    precondition(secondDraftRestore.savedLayout.panes == draftLayout.panes,
                 "紧接着再次启动同一窗口时仍恢复原tab，不读取半恢复布局")
    let draftSaved = secondDraftRestore.savedLayout
    precondition(draftSaved.composer?.text == draftText || draftSaved.composerWorkspace?.drafts.contains(where: { $0.state.text == draftText }) == true,
                 "抑制恢复中写入后仍须完整保留草稿")
    note("PASS restoration write transaction: nonempty legacy draft publication cannot replace the original tab; immediate second mount retains panes and draft")
    let fallback = device.windowWorkspaceJournal.restore(.exactOrLatest(UUID().uuidString))!
    precondition(fallback.layout == saved.layout && fallback.panes == saved.panes)
    note("PASS actual window lifecycle: structural edits persist without a text edit; two groups/four tabs; independent composer default; latest single window cannot replace workspace recovery")
    AppearancePreferences.shared.values.ui = .large
    AppearancePreferences.shared.values.code = .extraLarge
    precondition(!NSApp.isActive)
    exit(0)
}
#endif
