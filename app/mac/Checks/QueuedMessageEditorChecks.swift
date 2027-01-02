#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func checkEditorNotice(in host: NSView, identifier: String, expected: String?,
                                  minimumBottom: CGFloat = 0, state: String) {
    func visibleLabels(_ view: NSView) -> [NSTextField] {
        if view.isHidden { return [] }
        return (view as? NSTextField).map { [$0] } ?? view.subviews.flatMap(visibleLabels)
    }
    let labels = visibleLabels(host)
    let notices = labels.filter { $0.accessibilityIdentifier() == identifier }
    guard let expected else {
        precondition(notices.isEmpty, "\(state): unexpected visible notice")
        return
    }
    let summary = expected.split(maxSplits: 1, whereSeparator: \.isNewline).first.map(String.init) ?? ""
    guard notices.count == 1, let notice = notices.first else { preconditionFailure("\(state): missing visible notice") }
    precondition(notice.stringValue == expected || notice.stringValue == summary, "\(state): incorrect notice")
    let duplicates = labels.filter { $0.stringValue.split(maxSplits: 1, whereSeparator: \.isNewline).first.map(String.init) == summary }
    precondition(duplicates.count == 1, "\(state): notice appears \(duplicates.count) times in the same editor")
    if minimumBottom > 0 {
        let frame = host.convert(notice.bounds, from: notice)
        let bottom = host.isFlipped ? host.bounds.maxY - frame.maxY : frame.minY - host.bounds.minY
        precondition(bottom >= minimumBottom, "\(state): notice bottom clearance \(bottom) < \(minimumBottom)")
    }
}

@MainActor private final class QueuedEditorCheckWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refuse() -> Never {
        FileHandle.standardError.write(Data("FAIL queued editor: presentation requested\n".utf8))
        exit(1)
    }
    override func makeKey() { refuse() }
    override func makeMain() { refuse() }
    override func makeKeyAndOrderFront(_ sender: Any?) { refuse() }
    override func orderFront(_ sender: Any?) { refuse() }
    override func orderBack(_ sender: Any?) { refuse() }
    override func orderFrontRegardless() { refuse() }
    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) {
        if place != .out { refuse() }
        super.order(place, relativeTo: otherWin)
    }
}

@MainActor func queuedMessageEditorChecks() -> Never {
    func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("FAIL queued editor: \(message)\n".utf8))
        exit(1)
    }
    func require(_ condition: @autoclosure () -> Bool, _ message: String) {
        if !condition() { fail(message) }
    }
    guard let directory = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] else { fail("missing private output") }
    let output = URL(fileURLWithPath: directory).standardizedFileURL.resolvingSymlinksInPath()
    require(output.path.hasPrefix("/private/tmp/") || output.path.hasPrefix("/tmp/"), "requires a private temporary output directory")
    _ = NSApplication.shared
    if NSApp.activationPolicy() != .prohibited { _ = NSApp.setActivationPolicy(.prohibited) }
    var activation: Notification.Name?
    let observers = [NSApplication.didBecomeActiveNotification, NSWindow.didBecomeKeyNotification, NSWindow.didBecomeMainNotification].map { event in
        NotificationCenter.default.addObserver(forName: event, object: nil, queue: .main) { note in
            if activation == nil { activation = note.name }
        }
    }
    defer { for observer in observers { NotificationCenter.default.removeObserver(observer) } }
    func safe(_ phase: String) {
        if let activation { fail("\(phase): \(activation.rawValue)") }
        require(NSApp.activationPolicy() == .prohibited, "\(phase): activation policy changed")
        require(!NSApp.isActive && !NSRunningApplication.current.isActive, "\(phase): check became active")
        if let window = NSApp.windows.first(where: { $0.isVisible || $0.isKeyWindow || $0.isMainWindow }) {
            fail("\(phase): unexpected visible, key or main window \(type(of: window))")
        }
        let current = NSWorkspace.shared.frontmostApplication?.processIdentifier
        require(current != ProcessInfo.processInfo.processIdentifier, "\(phase): check came to the foreground")
    }
    safe("start")
    let dark = CommandLine.arguments.contains("--queued-editor-dark")
    var states: [String] = []
    func composer(in view: NSView) -> ComposerTextView? {
        if let editor = view as? ComposerTextView { return editor }
        for child in view.subviews {
            if let editor = composer(in: child) { return editor }
        }
        return nil
    }
    func capture(_ name: String, _ session: QueuedMessageEditingSession, _ workspace: ConversationWindowModel) {
        let controller = QueuedMessageEditorController(session: session, window: workspace, tab: workspace.focused)
        let host = controller.view
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        host.appearance = appearance
        host.wantsLayer = true
        appearance?.performAsCurrentDrawingAppearance { host.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor }
        host.frame = NSRect(x: 0, y: 0, width: 560, height: 300)
        let window = QueuedEditorCheckWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.contentViewController = controller
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        window.setContentSize(NSSize(width: 560, height: max(150, host.fittingSize.height)))
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        host.layoutSubtreeIfNeeded()
        safe("\(name) layout")
        guard let editor = composer(in: host), editor.window === window,
              editor.string == session.editor.submission else { fail("\(name): production composer did not mount with the current draft") }
        checkEditorNotice(in: host, identifier: "queued-editor-notice", expected: session.noticeText,
                          minimumBottom: 12, state: name)
        if let container = editor.textContainer { editor.layoutManager?.ensureLayout(for: container) }
        editor.needsDisplay = true
        host.needsDisplay = true
        host.displayIfNeeded()
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fail("failed to allocate screenshot") }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { fail("failed to encode screenshot") }
        do { try png.write(to: output.appendingPathComponent("queued-editor-\(name)-\(dark ? "dark" : "light").png")) }
        catch { fail(error.localizedDescription) }
        states.append(name)
        window.contentViewController = nil
        window.close()
        safe("\(name) close")
    }

    ConversationStore.inspectQueuedEditor { workspace, message, project, setCatalog in
        let tab = workspace.focused
        let store = tab.store
        guard let context = message.editContext else { fail("missing queue fixture identity") }
        let ordinaryFile = output.appendingPathComponent("ordinary-draft.md")
        do { try Data("Ordinary draft attachment".utf8).write(to: ordinaryFile) }
        catch { fail(error.localizedDescription) }
        let ordinary = workspace.composer(for: tab)
        var keyboardEdit: QueuedMessageEditingSession?
        let queue = SendQueueController(store: store, composer: ordinary, prepareContext: {}, edit: { keyboardEdit = $0 })
        guard let stack = queue.view as? NSStackView,
              let table = stack.arrangedSubviews.compactMap({ $0 as? NSScrollView }).first?.documentView as? NSTableView,
              let enter = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                  windowNumber: 0, context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)
        else { fail("missing queue table") }
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        table.keyDown(with: enter)
        require(keyboardEdit?.editor.submission == message.text, "Return must open the selected queued message")
        ordinary.fillIfEmpty("普通草稿保留", attachments: [ordinaryFile])
        let originalDraft = ordinary.savedDraft
        let originalExecution = store.nextTurn
        let session = QueuedMessageEditingSession(store: store, messageID: message.id)!
        require(session.editor.submission == message.text && session.target.nextTurn?.choice.model == context.selection
                && session.target.nextTurn?.choice.effort == context.effort, "editor must start from the queue's own instruction")
        require(session.retained.map(\.id) == [0] && session.retained.first?.name == "notes.md"
                && session.editor.attachments.isEmpty, "host-only attachment must be retained without a local upload")
        capture("initial", session, workspace)

        let catalog = store.modelCatalog(for: context.runtimeId)
        setCatalog(.loading)
        var retainedModel = ComposerContext(tab: tab, model: session.editor, editingTarget: session.target)
        require(retainedModel.selectedModelName == "sample-native" && !retainedModel.chosenModelUnavailable,
                "loading a model catalog must keep the captured model visible")
        setCatalog(.ready([]))
        retainedModel = ComposerContext(tab: tab, model: session.editor, editingTarget: session.target)
        require(store.modelCatalog(for: context.runtimeId) == .ready([]), "fixture must offer a loaded, empty model catalog")
        require(retainedModel.chosenModelUnavailable, "the ready catalog must identify the saved selection as unavailable")
        require(retainedModel.selectedModelName == "sample-native", "a missing model must retain its original name")
        require(retainedModel.submission().canSubmitDraft,
                "a missing original model must permit content-only edits: \(retainedModel.inputIssue ?? "no issue"), canSave=\(session.canSave), loading=\(store.isLoading)")
        guard let savedSelection = session.replacement?.selection else { fail("missing retained-model replacement") }
        require(savedSelection == context.selection, "saving content must keep the original queued model")
        capture("retained-model", session, workspace)
        session.target.chooseEffort("high")
        require(!session.canSave && session.replacement == nil && session.target.recordedModelName == nil,
                "editing execution settings still requires a model offered by the current catalog")
        session.target.chooseEffort(context.effort)
        require(session.canSave, "restoring the queued execution settings must allow editing content again")
        setCatalog(catalog)
        require(ComposerContext(tab: tab, model: session.editor, editingTarget: session.target).selectedModelName
                == catalog?.models?.first(where: { $0.selection == context.selection })?.name,
                "use the regular model name when the catalog offers the captured selection")

        session.editor.receiveDraft(.init(text: "", attachments: []))
        let attachmentOnly = ComposerContext(tab: tab, model: session.editor, editingTarget: session.target)
        require(attachmentOnly.submission().canSubmitDraft, "retained attachments also count as input")
        guard let retainedOnly = session.replacement else { fail("missing attachment-only replacement") }
        require(retainedOnly.retainedAttachments == [0] && retainedOnly.turn.attachments.isEmpty, "original attachments must travel as indices, not uploaded local paths")
        session.removeRetained(0)
        require(!session.canSave, "empty queued instructions must not be saved")

        let added = output.appendingPathComponent("new-input.md")
        do { try Data("Synthetic new attachment".utf8).write(to: added) }
        catch { fail(error.localizedDescription) }
        session.editor.fillIfEmpty("修改排队消息，附上这份轮次检查结果。", attachments: [])
        session.editor.addAttachments([added])
        let targetRuntime = "sample-review"
        let newSelection = ModelSelection.native(providerId: "sample", modelId: "sample-native")
        session.target.chooseModel(nil)
        require(session.target.nextTurn?.choice.model == nil, "editor must allow clearing the captured model")
        session.target.chooseRuntime(targetRuntime)
        session.target.chooseModel(newSelection)
        let resolved = ComposerContext(tab: tab, model: session.editor, editingTarget: session.target)
        guard let resolvedTurn = session.replacement?.turn else { fail("missing resolved replacement") }
        require(resolved.nextTurnEffort == "medium" && resolvedTurn.effort == nil,
                "changing only the queued model must leave the displayed effort implicit in the request")
        session.target.chooseEffort("high")
        let permission = session.target.nextTurn?.permissionModes.first?.id
        if let permission { session.target.choosePermissionMode(permission) }
        guard case let .replace(id, revision, runtime, selection, retained, turn)? = session.replacement?.operation else { fail("missing replacement instruction") }
        require(id == message.id && revision == context.revision && runtime == targetRuntime && selection == newSelection
                && retained.isEmpty && turn.text == session.editor.submission && turn.attachments == [added.path]
                && turn.effort == "high" && turn.permissionMode == permission, "replacement must encode edited input, target and revision")
        require(ordinary.savedDraft == originalDraft && store.nextTurn == originalExecution, "queued edit must not touch ordinary input")
        capture("edited", session, workspace)

        let preparation = ContextPreparation(queuedMessageId: message.id, workId: "synthetic-preparation",
            targetRuntimeId: context.runtimeId, isPreparing: true, isDispatching: false, canEditMessage: true, canRetrySummary: false)
        project(message, preparation, false)
        require(session.executionLocked, "context preparation must lock this queued instruction's execution settings")
        let locked = QueuedMessageEditingSession(store: store, messageID: message.id)!
        locked.editor.receiveDraft(.init(text: message.text + "\n补充正在准备发送的内容。", attachments: []))
        require(locked.canSave, "preparation may still allow editing the message before it binds the request")
        capture("preparing", locked, workspace)

        project(message, nil, true)
        require(!session.canSave && session.replacement == nil, "another pending operation must block saving")
        capture("busy", session, workspace)
        project(message, nil, false)
        let disconnected = QueuedMessageEditingSession(store: store, messageID: message.id)!
        disconnected.editor.receiveDraft(.init(text: "提交失败也保留这一版", attachments: [added]))
        disconnected.save { fail("a disconnected edit must not report success") }
        require(disconnected.failure != nil && disconnected.editor.attachments == [added] &&
                disconnected.editor.submission == "提交失败也保留这一版", "a failed receipt must retain the edit")
        capture("failed", disconnected, workspace)
        var changed = message
        changed.editContext?.revision += 1
        project(changed, nil, false)
        require(!session.canSave && session.replacement == nil && session.issue != nil, "a concurrent edit must block stale replacement")
        capture("stale", session, workspace)
        project(nil, nil, false)
        require(QueuedMessageEditingSession(store: store, messageID: message.id) == nil, "a departed message cannot open a new editor")
        require(!session.canSave && session.replacement == nil && session.issue != nil, "an item that left the queue must not be resubmitted")
        require(session.editor.submission == turn.text && session.editor.attachments == [added] && ordinary.savedDraft == originalDraft,
                "stale or dispatched item must leave the edit and ordinary composer intact")
        capture("dispatched", session, workspace)
    }
    safe("finish")
    do { try Data(("PASS queued editor: " + states.joined(separator: ", ") + "\n").utf8).write(to: output.appendingPathComponent("queued-editor-check.txt")) }
    catch { fail(error.localizedDescription) }
    print("PASS queued editor: \(states.joined(separator: ", "))")
    exit(0)
}
#endif
