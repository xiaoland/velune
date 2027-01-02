#if DEBUG
import UIKit

extension PreviewData {
    private static var checkedComposerKeyboard = false

    static func validateComposerKeyboard(in host: WorkspaceViewController) {
        guard !checkedComposerKeyboard, Acceptance.enabled, ProcessInfo.processInfo.arguments.contains("--preview-composer"),
              let model = host.controller.model, model.peer == "preview" else { return }
        checkedComposerKeyboard = true
        let bar = ComposerBarView(model: model, controller: host.controller)
        let previous = ComposerTextView.focusedInstance
        bar.frame = CGRect(x: 24, y: 96, width: max(320, host.view.bounds.width - 48), height: 230)
        host.view.addSubview(bar)
        bar.layoutIfNeeded()
        bar.acceptanceCheckReturn()
        bar.removeFromSuperview()
        previous?.becomeFirstResponder()
        Acceptance.log("PASS Composer iPad Return routes references and literal slash drafts")
    }

    static func validateComposerInterface(_ workspace: WorkspaceController) {
        guard let model = workspace.model else { preconditionFailure("Missing preview conversation") }
        let id = workspace.windowStore.layout.groups[0].id
        workspace.windowStore.split(.vertical)
        workspace.windowStore.focus(group: id)
        workspace.windowStore.mutate { $0.tools.move(.composer, to: .docked(.bottom)) }

        let native = RuntimeModel(selection: .native(providerId: "preview", modelId: "native"),
                                  name: "Preview Native", reasoningEfforts: ["low", "high"])
        model.composer.catalog.installPreview([native] + models, for: model.composer.catalogTarget)
        let text = "正文中可 /model 切换模型"
        let file = ComposerAttachment(id: "preview-notes", name: "composer-preview-notes.txt", bytes: 40)
        var state = model.composerState
        state.text = text
        state.composerSchema = 2
        state.sharedInput = .init(id: "preview-composer", revision: 1, content: .init(text: text, attachments: [file]))
        model.restore(state)

        let bar = ComposerBarView(model: model, controller: workspace)
        bar.docked = true
        for width: CGFloat in [460, 1115, 1116, 1300, 1116, 1115, 460] {
            bar.frame = CGRect(x: 0, y: 0, width: width, height: 220)
            bar.setNeedsLayout()
            bar.layoutIfNeeded()
            let geometry = bar.acceptanceGeometry
            guard let recipient = geometry.recipient, let attachments = geometry.attachments else {
                preconditionFailure("Missing shared recipient or attachment")
            }
            if width >= 1116 {
                precondition(abs(recipient.maxX + 16 - geometry.editor.minX) < 1)
                precondition(abs(geometry.editor.maxX + 16 - attachments.minX) < 1)
                precondition(abs(recipient.width - 208) < 1 && abs(attachments.width - 208) < 1)
                precondition(geometry.editor.width >= 639)
            } else {
                precondition(abs(recipient.minX - geometry.editor.minX) < 1)
                precondition(abs(attachments.minX - geometry.editor.minX) < 1)
                precondition(recipient.maxY <= attachments.minY && attachments.maxY <= geometry.editor.minY)
            }
            precondition(bar.acceptanceInput.text == text && model.composer.inputAttachments == [file])
            let report = bar.acceptanceReport
            var heightKeys = ["sendHeight", "projectHeight", "executionHeight"]
            if report["moreVisible"] as? Bool == true { heightKeys.append("moreHeight") }
            if report["attachmentVisible"] as? Bool == true { heightKeys.append("attachmentHeight") }
            if report["sessionStatusVisible"] as? Bool == true { heightKeys.append("statusHeight") }
            let heights = heightKeys.map { report[$0] as? CGFloat ?? 0 }
            precondition(heights.allSatisfy { $0 >= ComposerControlStyle.touchTarget },
                         "Composer actions must keep at least the shared 44 pt touch target")
            precondition(Set(heights).count == 1, "Visible composer actions must share one vertical control height")
            if report["attachmentVisible"] as? Bool == true {
                precondition((report["attachmentWidth"] as? CGFloat ?? 0) >= ComposerControlStyle.touchTarget,
                             "The icon-only attachment action must remain at least 44 pt wide")
            }
        }
        let alignment = bar.acceptanceNoticeAlignment()
        precondition(abs(alignment.notice - alignment.editor) < 0.5,
                     "Composer notice must align with the first character of the editor")

        validateExecutionPicker(model, workspace: workspace, native: native)
        validateExecutionLocations()
        Acceptance.log("PASS Composer iPad wings and execution picker")
    }

    private static func validateExecutionPicker(_ model: ConversationModel, workspace: WorkspaceController, native: RuntimeModel) {
        let runtime = model.runtimeID
        let snapshot = model.snapshot!
        let owner = "preview"
        let context = ComposerContextKey.conversation(ownerId: owner, conversationId: snapshot.conversation.id)
        let choices = ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false)
        model.composer.installPreviewTarget(.init(
            request: .init(runtimeId: snapshot.conversation.runtimeId, conversationId: snapshot.conversation.id),
            ownerId: owner, context: context, target: .init(context: context, revision: 0, choices: choices),
            defaultRuntimeId: snapshot.contextRuntimeId,
            basis: .init(runtimeId: runtime, runtimeType: nil, providers: [], conversationRuntimeId: snapshot.contextRuntimeId,
                         newConversation: .chosen(choice: .init()))))
        let catalogue = [native] + models
        let target = model.composer.catalogTarget
        model.composer.catalog.installPreview(catalogue, for: target, loading: true)
        let picker = ExecutionPickerViewController(model: model, workspace: workspace, showQuota: {})
        picker.loadViewIfNeeded()
        picker.view.frame = CGRect(x: 0, y: 0, width: 490, height: 420)
        guard let list = composerView("executionModelList", in: picker.view) as? WorkspacePanelList,
              let stack = list.superview as? UIStackView,
              let index = stack.arrangedSubviews.firstIndex(of: list) else { preconditionFailure("Missing model list") }
        // An equivalent container must leave every accessibility lookup and layout assertion valid.
        stack.removeArrangedSubview(list)
        list.removeFromSuperview()
        let wrapper = UIView()
        wrapper.addSubview(list)
        list.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            list.topAnchor.constraint(equalTo: wrapper.topAnchor), list.bottomAnchor.constraint(equalTo: wrapper.bottomAnchor),
            list.leadingAnchor.constraint(equalTo: wrapper.leadingAnchor), list.trailingAnchor.constraint(equalTo: wrapper.trailingAnchor),
        ])
        stack.insertArrangedSubview(wrapper, at: index)
        picker.view.layoutIfNeeded()
        guard let search = composerView("executionModelSearch", in: picker.view) as? UISearchTextField,
              let modelList = composerView("executionModelList", in: picker.view) as? WorkspacePanelList,
              let footer = composerView("executionPickerFooter", in: picker.view) else {
            preconditionFailure("Missing accessible execution picker sections")
        }
        func rect(_ view: UIView) -> CGRect { view.convert(view.bounds, to: picker.view) }
        precondition(rect(search).maxY <= rect(modelList).minY && rect(modelList).maxY <= rect(footer).minY)
        precondition(modelList.numberOfSections == 3 && modelList.item(at: IndexPath(item: 0, section: 0)) == "default:model")
        let nativeRow = IndexPath(item: 0, section: 1)
        precondition(modelList.item(at: nativeRow) == "model:" + String(describing: native.selection))
        precondition(modelList.item(at: IndexPath(item: 0, section: 2)) == "model:" + String(describing: models[0].selection))
        let buttons = ["executionAgent", "executionEffort", "executionPermission", "executionMore"].map {
            composerView($0, in: footer)!
        }
        let visible = buttons.filter { !$0.isHidden }.map { rect($0).midX }
        precondition(visible == visible.sorted() && Set(visible).count == visible.count)

        guard let effort = composerView("executionEffort", in: footer) as? UIButton else {
            preconditionFailure("Missing accessible effort picker")
        }
        precondition(picker.collectionView(modelList, shouldSelectItemAt: nativeRow))
        picker.collectionView(modelList, didSelectItemAt: nativeRow)
        precondition(!effort.isEnabled && effort.configuration?.title == L10n.text("正在读取推理强度…"))
        precondition(picker.acceptanceCompletionCount == 0)
        model.composer.catalog.installPreview(catalogue, for: target)
        picker.acceptanceRefresh()
        precondition(model.composer.selection == native.selection && model.composer.effortOptions == ["low", "high"])
        precondition(effort.isEnabled && picker.acceptanceCompletionCount == 0)
        picker.acceptanceSelectEffort("high")
        precondition(model.composer.chosenEffort == "high" && picker.acceptanceCompletionCount == 1)

        let managed = IndexPath(item: 0, section: 2)
        precondition(picker.collectionView(modelList, shouldSelectItemAt: managed))
        picker.collectionView(modelList, didSelectItemAt: managed)
        precondition(model.composer.selection == models[0].selection && model.composer.effortReady
                     && model.composer.effortOptions.isEmpty && picker.acceptanceCompletionCount == 2)
    }

    private static func composerView(_ identifier: String, in view: UIView) -> UIView? {
        if view.accessibilityIdentifier == identifier { return view }
        return view.subviews.lazy.compactMap { composerView(identifier, in: $0) }.first
    }

    private static func validateExecutionLocations() {
        let workspace = controller()
        guard let browser = workspace.lists.browser("preview"), let harnesses = browser.harnesses,
              let project = browser.project("/sample/velune", for: "sample") else {
            preconditionFailure("Missing preview execution locations")
        }
        browser.harnesses = [
            .init(id: "sample", name: "Codex", enabled: true, environment: "Local", environmentID: "local"),
            .init(id: "duplicate", name: "Codex 2", enabled: true, environment: "Local", environmentID: "local"),
            .init(id: "claude", name: "Claude", enabled: true, environment: "Local", environmentID: "remote"),
        ]
        for agent in ["duplicate", "claude"] { browser.workingDirectoryProjects[agent] = [project] }
        workspace.newConversation(on: browser.peer)
        guard let draft = workspace.model, draft.isNew else { preconditionFailure("Expected a project draft") }
        draft.composer.chooseProject(key: project.project, name: project.name, awaitingAgent: false)
        let locations = workspace.executionLocations(for: project.project, model: draft)
        precondition(locations.count == 2 && locations.first?.current == true)
        let alternate = locations[1]
        precondition(alternate.enabled && alternate.agent.id == "claude")
        let picker = ExecutionLocationPicker(locations: locations) { _ in }
        picker.loadViewIfNeeded()
        guard let list = composerView("executionLocationList", in: picker.view) as? WorkspacePanelList else {
            preconditionFailure("Missing accessible execution locations")
        }
        precondition(list.acceptanceRows.map { $0["detail"] } == locations.map { Optional($0.detail) })
        precondition(!picker.collectionView(list, shouldSelectItemAt: IndexPath(item: 0, section: 0))
                      && picker.collectionView(list, shouldSelectItemAt: IndexPath(item: 1, section: 0)))
        workspace.chooseExecutionLocation(alternate, project: project.project, for: draft)
        precondition(draft.runtimeID == "claude" && draft.composer.projectAvailable)
        browser.harnesses = harnesses
    }

    static func validateExecution(_ model: ConversationModel, snapshot: DeliveredSnapshot) -> ConversationModel {
        let draft = draft()
        let owner = "fixture"
        let context = ComposerContextKey.newConversation
        let empty = ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false)
        func receivePlan(for runtime: String, models: [RuntimeModel]) {
            let request = ComposerTargetRequest(runtimeId: runtime, conversationId: nil)
            let basis = NextTurnInput(runtimeId: runtime, runtimeType: nil, providers: [], newConversation: .lastChosen)
            draft.composer.installPreviewTarget(.init(request: request, ownerId: owner, context: context,
                target: .init(context: context, revision: 0, choices: empty), defaultRuntimeId: runtime, basis: basis))
            draft.composer.catalog.installPreview(models, for: draft.composer.catalogTarget)
        }
        receivePlan(for: "sample", models: models)
        draft.composer.draft = "保留两行草稿\n第二行"
        draft.composer.chooseModel(models[0].selection)
        assert(draft.composer.submissionChoice(for: "sample")?.model == models[0].selection,
               "Choosing a model must change the first-turn submission choice")
        draft.composer.chooseProject("/sample/velune")
        draft.composer.chooseRuntime("claude", suggestedDirectories: workingDirectoryProjects["claude"]!.flatMap(\.directories))
        receivePlan(for: "claude", models: [])
        assert(draft.composer.selection == nil && draft.composer.draft.contains("第二行") && draft.cwd == nil,
               "Switching agents must preserve the input without using the previous agent's model")
        draft.composer.chooseProject("/sample/website")
        draft.composer.chooseRuntime("sample", suggestedDirectories: workingDirectoryProjects["sample"]!.flatMap(\.directories))
        receivePlan(for: "sample", models: models)
        assert(draft.composer.selection == models[0].selection && draft.cwd == nil,
               "Returning to the original agent must restore its explicit model after its plan arrives")
        draft.composer.chooseProject("/sample/velune")
        let state = try! JSONDecoder().decode(ComposerState.self, from: JSONEncoder().encode(draft.composerState))
        let selection = ComposerExecution(restoring: state, defaultRuntime: "sample")
        assert(selection.pickedModels == ["sample"])
        var shared = selection.merging(with: nil, localOwner: owner)
        assert(ComposerExecution(shared, localOwner: owner, previous: selection).pickedModels == ["sample"])
        shared.choices.removeAll()
        assert(ComposerExecution(shared, localOwner: owner, previous: selection).pickedModels.isEmpty)
        draft.composer.resetExecution()
        assert(!draft.composer.hasFixedExecution && draft.composer.selection == nil)
        assert(draft.composerState.choices?.isEmpty == true && draft.composer.explicitAgentID == nil)
        draft.composer.chooseModel(nil)
        assert(draft.composer.hasFixedExecution)
        let restored = ConversationModel(client: RemoteClient(), target: draft.target)
        restored.restore(try! JSONDecoder().decode(ComposerState.self, from: JSONEncoder().encode(draft.composerState)))
        var withModel = snapshot
        withModel.modelRecordKey = "previous-model"
        restored.merge(withModel)
        assert(restored.composer.selection == nil && restored.composer.draft == draft.composer.draft)
        assert(restored.composer.destination.cwd == "/sample/velune")
        let originalTarget = model.currentTarget
        let switched = ConversationModel(client: model.client, target: originalTarget)
        switched.merge(snapshot); switched.loading = false
        switched.composer.draft = "保留已有会话的输入"
        switched.composer.chooseRuntime("claude", suggestedDirectories: [])
        assert(switched.runtimeID == "claude" && switched.currentTarget == originalTarget
            && switched.cwd == snapshot.conversation.cwd && switched.composer.draft == "保留已有会话的输入")
        switched.busy = true
        assert(!switched.composer.canChooseAgent)
        switched.busy = false
        var locked = snapshot
        locked.cursor.sequence += 1
        locked.actions.inputAccess = .readOnly
        switched.merge(locked)
        switched.composer.chooseRuntime("sample", suggestedDirectories: [])
        assert(switched.runtimeID == "claude" && !switched.composer.canChooseAgent)

        var external = locked
        external.cursor.sequence += 1
        external.actions.inputAccess = .externalQueue
        external.followUp.canQueue = true
        let availability = TakeoverAvailability(ownerToken: "fixture-owner", method: .session,
                                                unavailableReason: nil, confirmation: nil)
        let externalOwner = ExternalController(name: "Codex", usesOwnerSettings: true, takeover: availability)
        external.followUp.externalController = externalOwner
        switched.merge(external)
        precondition(!switched.composer.canEditExecution && !switched.composer.canChooseAgent)
        precondition(switched.composer.primaryMode == .queue && switched.composerStatus(in: nil)?.recovery == .takeover)
        precondition(switched.controlMenuAction == L10n.text("接管会话"))
        let input = SubmittedInput(id: "fixture-input", generation: 0, content: .init(text: "fixture", attachments: []))
        let submission = switched.composer.turnSubmission(.queue, input: input, next: switched.composer.nextTurn)
        precondition(submission.runtime == external.contextRuntimeId && submission.selection == nil
                     && submission.turn.effort == nil && submission.turn.permissionMode == nil,
                     "External queue submissions must use the holder's execution settings")
        switched.takeoverFailure = (external.contextRuntimeId, external.conversation.id, externalOwner, "fixture failure")
        precondition(switched.currentTakeoverFailure == "fixture failure")
        external.cursor.sequence += 1
        external.followUp.externalController?.takeover.ownerToken = "different-owner"
        switched.merge(external)
        precondition(switched.currentTakeoverFailure == nil, "A new owner must not inherit the previous failure")
        external.cursor.sequence += 1
        external.followUp.externalController = externalOwner
        switched.merge(external)
        switched.takeoverFailure = (external.contextRuntimeId, external.conversation.id, externalOwner, "fixture failure")
        external.cursor.sequence += 1
        external.followUp.externalController?.takeover.unavailableReason = "changed"
        switched.merge(external)
        precondition(switched.currentTakeoverFailure == nil, "A changed reason must clear the previous failure")
        switched.activeTakeover = externalOwner
        external.cursor.sequence += 1
        external.followUp.externalController = nil
        switched.merge(external)
        precondition(switched.composerStatus(in: nil)?.recovery == .takeover,
                     "The takeover button remains present while the operation settles")
        switched.activeTakeover = nil
        precondition(switched.currentTakeoverFailure == nil)
        precondition(switched.composer.draft == "保留已有会话的输入")

        let projectBrowser = ConversationBrowserModel(client: model.client, peer: model.peer)
        projectBrowser.harnesses = harnesses
        let website = workingDirectoryProjects["claude"]![0]
        projectBrowser.workingDirectoryProjects = ["sample": [website], "claude": [website]]
        let projectDraft = PreviewData.draft()
        let projectLists = DeviceLists(windowStore: WindowStore(route: WindowRoute(id: "preview", peer: "preview"),
                                                         directory: DeviceDirectory()), preview: projectBrowser)
        defer { withExtendedLifetime(projectLists) {} }
        projectDraft.composer.projects = .init(lists: projectLists, peer: projectDraft.peer)
        projectBrowser.chooseProject(website, for: projectDraft)
        assert(!projectDraft.composer.projectAvailable && projectDraft.composer.destination.project == website.project)
        projectBrowser.choose("sample", for: projectDraft)
        assert(projectDraft.composer.projectAvailable)
        let projectState = try! JSONDecoder().decode(ComposerState.self, from: JSONEncoder().encode(projectDraft.composerState))
        assert(projectState.destination?.project == website.project && projectState.destination?.cwd == nil)
        let noRoots = WorkingDirectoryProject(project: "native", name: "原生项目", canSelectProject: true, directories: [])
        projectBrowser.workingDirectoryProjects["sample"] = [noRoots]
        assert(projectBrowser.selectableProjects.contains { $0.project == noRoots.project })
        assert(projectBrowser.project(noRoots.project, for: "sample") == nil)
        projectBrowser.runtimes = [.init(enabled: true, id: "sample", name: "Cohub", typeId: .cohub, gatewayId: "", settings: [:])]
        assert(projectBrowser.project(noRoots.project, for: "sample")?.canSelectProject == true)

        return draft
    }

    static func validateInteractionReplies(snapshot: DeliveredSnapshot) {
        let interaction = RuntimeInteraction(id: "preview-async-question", kind: .asyncUserInput(
            questions: [InteractionQuestion(id: "question", text: "要继续吗？", options: [], secret: false)],
            delivery: .conversationInput))
        let request = ConversationRequest(interaction, in: snapshot)
        precondition(request.asynchronous)
        request.beginReply(.cancel)
        precondition(request.flight == .cancel && request.progressTitle == L10n.text("正在忽略提问"),
                     "Ignoring an asynchronous question must use its own progress copy")
        precondition(request.hiddenWhileSubmitting,
                     "Ignoring an asynchronous question must close the card immediately")
        request.failReply("网络中断")
        precondition(!request.hiddenWhileSubmitting && request.failure == "网络中断",
                     "A failed ignore must restore the same card with the failure")
        request.beginReply(.answers(answers: []))
        precondition(request.flight == .answers && request.progressTitle == L10n.text("正在提交回答"),
                     "Answers must keep their own in-flight state")
        request.beginReply(.decision(optionId: "allow"))
        precondition(request.flight == .decision && request.progressTitle == L10n.text("正在提交决定"),
                     "Decisions must not share the answers in-flight state")

        let model = ConversationModel(client: RemoteClient(), target: .init(peer: "preview", runtime: "sample", cwd: nil))
        func install(_ sequence: UInt64, pending: [RuntimeInteraction]) {
            var next = snapshot
            next.cursor = .init(generation: 90, sequence: sequence)
            next.pendingInteractions = pending
            model.merge(next)
        }
        install(1, pending: [interaction])
        guard let live = model.requests.first else { preconditionFailure("Missing reconstructed async question") }
        model.settleRequest(live)
        precondition(model.requests.isEmpty, "A settled interaction must close immediately")
        install(2, pending: [])
        install(3, pending: [interaction])
        precondition(model.requests.isEmpty,
                     "A stale snapshot must not resurrect a question whose reply already completed remotely")
        print("PASS iOS interaction reply flight reconciliation")
    }

    static func validateOutgoing(snapshot: DeliveredSnapshot) {
        let attachment = ComposerAttachment(id: "outgoing-file", name: "notes.txt", bytes: 12)
        var outgoing = OutgoingMessage(id: "submission:outgoing", content: .init(text: "立即进正文", attachments: [attachment]),
                                       snapshot: snapshot, showsInTranscript: true)
        let initialMessages = Dictionary(uniqueKeysWithValues: snapshot.messages.map { ($0.id, $0) })
        func reconcile(in snapshot: DeliveredSnapshot, justAcknowledged: Bool) -> OutgoingMessage? {
            outgoing.reconciled(in: snapshot, justAcknowledged: justAcknowledged) { initialMessages[$0] }
        }
        precondition(reconcile(in: snapshot, justAcknowledged: false) == outgoing,
                     "An unacknowledged send must stay visible instead of waiting for the network response")
        var unanswered = [outgoing]
        unanswered.markUnconfirmed(outgoing.id)
        unanswered.settleUnconfirmed(outgoing.id, .unknown)
        precondition(unanswered.previews.first?.unconfirmed == true, "A send without an answer must stay visible and marked")
        var refused = unanswered
        refused.settleUnconfirmed(outgoing.id, .notSent)
        precondition(refused.isEmpty, "A send proved undelivered must leave the transcript")
        unanswered.settleUnconfirmed(outgoing.id, .accepted)
        precondition(unanswered.first?.acknowledged == true, "A confirmed send must wait for its echo")
        outgoing.receiptSettled = true
        precondition(reconcile(in: snapshot, justAcknowledged: true) == outgoing,
                     "A just-accepted send may wait for its echo while the runtime catches up")
        precondition(reconcile(in: snapshot, justAcknowledged: false) == nil,
                     "A terminal snapshot without the echo must not keep a duplicate optimistic row forever")

        let echo = DeliveredMessage(stamp: 3, completed: true, id: "echo", role: .user, timestampUnixMs: nil,
                                    blocks: [.text(text: "立即进正文"), .file(path: "/tmp/nested/notes.txt", bytes: 12)])
        var delivered = snapshot
        delivered.messages.append(echo)
        delivered.messageIds.append(echo.id)
        delivered.transcriptItems.append(.message(id: "echo-row", messageId: echo.id))
        delivered.transcriptOutline.append(.init(id: "echo-row", messageId: echo.id))
        let messages = Dictionary(uniqueKeysWithValues: delivered.messages.map { ($0.id, $0) })
        precondition(outgoing.reconciled(in: delivered, justAcknowledged: true) { messages[$0] } != nil,
                     "A filename cannot establish attachment identity")
        outgoing.submittedMessageId = echo.id
        precondition(outgoing.reconciled(in: delivered, justAcknowledged: true) { messages[$0] } == nil,
                     "A confirmed identity replaces the optimistic row")

        var early = OutgoingMessage(id: "submission:early", content: .init(text: "立即进正文", attachments: [attachment]),
                                    snapshot: snapshot, showsInTranscript: true)
        early.submittedMessageId = echo.id
        var ledger = [early]
        ledger.reconcile(in: delivered, justAcknowledged: false) { messages[$0] }
        precondition(ledger.count == 1 && ledger[0].echoVisible && ledger.previews.isEmpty,
                     "An echo observed before the receipt must hide the duplicate without forgetting the send")
        early = ledger[0]
        early.receiptSettled = true
        ledger = [early]
        ledger.reconcile(in: delivered, justAcknowledged: true) { messages[$0] }
        precondition(ledger.isEmpty, "Once the late receipt arrives, the already observed echo settles the optimistic row")

        let first = OutgoingMessage(id: "submission:first-steer", content: .init(text: "先插入", attachments: []),
                                    snapshot: snapshot, showsInTranscript: true, steering: true)
        let second = OutgoingMessage(id: "submission:second-steer", content: .init(text: "再插入", attachments: []),
                                     snapshot: snapshot, showsInTranscript: true, steering: true)
        ledger = [first, second]
        precondition(ledger.previews.map(\.id) == [first.id, second.id],
                     "Two steering submissions in flight must not overwrite each other")

        var missingQueue = OutgoingMessage(id: "submission:queued", content: .init(text: "排队内容", attachments: []),
                                           snapshot: snapshot, showsInTranscript: false)
        missingQueue.pendingQueueId = "queue-missing"
        precondition(missingQueue.queuedMessage?.id == "queue-missing" && missingQueue.queuedMessage?.submissionId == missingQueue.id,
                     "A queued receipt without its projection needs a temporary queue row")
        var canonical = snapshot
        canonical.followUp.queue = [QueuedMessage(id: "queue-missing", submissionId: missingQueue.id, text: "排队内容", attachments: [])]
        ledger = [missingQueue]
        ledger.reconcile(in: canonical, justAcknowledged: false) { messages[$0] }
        precondition(ledger.isEmpty, "The canonical queue row replaces the temporary receipt row")
        print("PASS iOS outgoing submission echo reconciliation")
    }

    static func validateDraftSync() {
        var sync = ComposerInputSync()
        let first = ComposerInputContent(text: " first ", attachments: [])
        let second = ComposerInputContent(text: "edited", attachments: [])
        sync.edit(first)
        let sent = sync.submission(first)!
        let choice = TurnChoice(effort: "high", permissionMode: "read_only")
        let turn = sent.turn(choice: choice)
        assert(sent.turn(choice: nil).effort == nil)
        assert(TurnSubmission(.queue, runtime: "sample", selection: nil, turn: turn).turn.effort == "high")
        let steering = TurnSubmission(.steer, runtime: "sample", selection: nil, turn: turn).turn
        assert(steering.text == "first" && steering.effort == nil && steering.permissionMode == "read_only")

        sync.edit(second)
        sync.saved(.init(id: sent.id, revision: 4, content: first), sent: first, current: second)
        assert(sync.pendingContent && sync.contentBaseline == 4)
        sync.edit(first)
        assert(sync.submission(first) != sent, "Typing the same text again must not lose the next draft")

        var local = ComposerInputSync()
        local.edit(first)
        let other = ComposerInput(id: "other", revision: 7, content: second)
        var remote = ComposerInputState(ownerId: "owner", revision: 1, inputs: [other],
                                        bindings: [.init(context: .newConversation, inputId: other.id, revision: 5)],
                                        targets: [], creations: [])
        assert(local.observe(remote, in: .newConversation) == nil && local.bindingBaseline == 5)
        var state = ComposerState()
        local.save(into: &state, content: first)
        var restored = ComposerInputSync(restoring: state)
        remote.bindings[0].revision += 1
        assert(restored.observe(remote, in: .newConversation) == nil && restored.bindingBaseline == 5)
        assert(restored.input?.content == first && restored.pendingBinding)

        var execution = ComposerExecution()
        execution.select("a", owner: "owner")
        let original = execution.merging(with: nil, localOwner: "owner")
        execution.select("b", owner: "owner")
        let edited = execution.merging(with: nil, localOwner: "owner")
        var target = ComposerTargetSync()
        target.markEdited()
        let saved = ComposerTarget(context: .newConversation, revision: 3, choices: original)
        target.saved(saved, sent: original, current: edited)
        assert(target.pending && target.baseline == 3)
        assert(!target.observe(saved, current: edited))
        assert(target.observe(.init(context: .newConversation, revision: 4, choices: edited), current: edited))
        assert(!target.pending && !target.observe(saved, current: edited) && target.shared?.choices == edited)
        var imports = AttachmentImports()
        let item = ComposerAttachmentImport(name: "notes") { .content("notes", Data()) }
        imports.enqueue(item)
        assert(imports.beginUpload(item.id, payload: .content("notes.txt", Data())))
        assert(imports.retry(item.id) == nil && imports.fail(item.id, issue: "offline"))
        assert(imports.retry(item.id)?.name == "notes.txt")
        assert(imports.remove(item.id))
        assert(!imports.beginUpload(item.id, payload: .content("notes.txt", Data())))
        assert(!imports.remove(item.id) && !imports.fail(item.id, issue: "late"))
        print("PASS iOS retained drafts and cancelled attachment imports")
        print("PASS iOS composer revisions, restored bindings and in-flight edits")
    }
}
#endif
