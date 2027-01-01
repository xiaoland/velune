#if DEBUG
import UIKit

extension Acceptance {
    private enum CatalogCheckError: Error { case readFailed }

    static func sendWithCatalog(_ step: Step, controller: WorkspaceController?) async {
        guard let model = controller?.model, model.peer != "preview", !model.isNew,
              let before = model.snapshot?.messageIds.count, let text = step.text else {
            return log("send-with-catalog: requires an existing fixture conversation and text")
        }
        let composer = model.composer
        let state = step.name ?? "loading"
        let read = Task {
            if state == "ready" { return await composer.catalog.loadForCurrentRuntime() }
            await composer.catalog.loadForCurrentRuntime {
                if state == "loading" { try await Task.sleep(for: .seconds(60)) }
                throw CatalogCheckError.readFailed
            }
        }
        defer { read.cancel() }
        if state != "loading" { await read.value }
        else { await Task.yield() }
        let deadline = ContinuousClock.now + .seconds(20)
        while state == "loading", !composer.catalog.loading, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        if state == "loading" { precondition(composer.catalog.loading) }
        if state == "failed" { precondition(composer.catalog.catalogFailure != nil) }
        if state == "ready" { precondition(composer.catalog.runtimeAvailable) }
        composer.draft = text
        precondition(composer.canSend, "An unread catalog must not block a continuing turn")
        let next = composer.nextTurn
        let content = ComposerInputContent(text: text, attachments: [])
        let request = composer.turnSubmission(.send, input: .init(id: "check", generation: 0, content: content), next: next)
        precondition(request.selection == next?.currentModel && request.turn.effort == nil,
                     "A continuing turn must send only history-backed model settings and no explicit effort")
        if state == "ready" {
            precondition(next?.model != nil && next?.effectiveEffort != nil && request.selection == nil,
                         "The fixture must show a default model and strength while submitting neither override")
        }
        composer.send()
        while (model.snapshot?.messageIds.count ?? 0) <= before, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(100))
        }
        precondition((model.snapshot?.messageIds.count ?? 0) > before, "The host did not return the sent turn")
        log("send-with-catalog \(state) accepted model=\(request.selection == nil ? "none" : "history") explicitEffort=false")
    }

    static func setText(_ step: Step, controller: WorkspaceController?, workspace: WorkspaceViewController?) {
        if let workspace {
            guard let composer = workspace.acceptancePanes.acceptanceConversation?.acceptanceComposer,
                  composer.model === controller?.model else { return log("text: no rendered composer") }
            let field = composer.acceptanceInput
            field.text = step.text ?? ""
            composer.textViewDidChange(field)
        } else { controller?.model?.composer.draft = step.text ?? "" }
        log("text set")
    }

    static func addAttachment(_ step: Step, controller: WorkspaceController?) {
        // Attaches a generated image (or, with `name: "file"`, a text file) to the focused composer.
        guard let model = controller?.model else { return log("attach: no model") }
        if step.name == "file" {
            model.composer.addAttachment(name: "acceptance-notes.txt", data: Data("Velune acceptance attachment \(Date())\n".utf8))
        } else {
            let image = UIGraphicsImageRenderer(size: CGSize(width: 320, height: 200)).pngData { context in
                UIColor.systemTeal.setFill(); context.fill(CGRect(x: 0, y: 0, width: 320, height: 200))
                UIColor.white.setFill(); context.fill(CGRect(x: 40, y: 40, width: 240, height: 120))
                ("Velune" as NSString).draw(at: CGPoint(x: 110, y: 85), withAttributes: [.font: UIFont.boldSystemFont(ofSize: 28)])
            }
            model.composer.addAttachment(name: "acceptance.png", data: image)
        }
        log("attach \(step.name ?? "image")")
    }

    static func readAttachments(controller: WorkspaceController?) async {
        // Reads every attachment of the focused conversation's loaded messages, as opening its chip does.
        guard let model = controller?.model, let snapshot = model.snapshot else { return log("attachments: no conversation") }
        var results: [String] = []
        for item in snapshot.transcriptItems {
            guard case .message(_, let id) = item, let message = model.message(id) else { continue }
            for (index, block) in message.blocks.enumerated() where block.isAttachment {
                let started = ContinuousClock.now
                do {
                    let data = try await model.attachmentContent(message, index: index)
                    let elapsed = ContinuousClock.now - started
                    results.append("\(message.attachmentDisplayName(index))=\(data.count)B/\(elapsed.components.seconds * 1000 + elapsed.components.attoseconds / 1_000_000_000_000_000)ms")
                } catch { results.append("\(message.attachmentDisplayName(index))=failed(\(mobileError(error).prefix(40)))") }
            }
        }
        log("attachments \(results)")
    }

    static func pressReturn(_ step: Step, controller: WorkspaceController?, workspace: WorkspaceViewController?) {
        guard let flags = modifiers(step.modifiers) else { return log("key: unknown modifier") }
        let view: ComposerTextView?
        if let workspace {
            guard let composer = workspace.acceptancePanes.acceptanceConversation?.acceptanceComposer,
                  composer.model === controller?.model else { return log("key: no rendered composer") }
            view = composer.acceptanceInput
        } else { view = ComposerTextView.focusedInstance }
        guard let view, view.isFirstResponder else { return log("return taken=false reason=no focused composer") }
        let taken = view.handleReturn(flags)
        if !taken { view.insertText("\n") }
        log("return modifiers=\(step.modifiers ?? []) taken=\(taken)")
    }

    static func chooseRuntime(_ step: Step, controller: WorkspaceController?) {
        if let controller, let model = controller.model { controller.browser(for: model)?.choose(step.text ?? "", for: model) }
        log("runtime \(controller?.model?.runtimeID ?? "")")
    }

    static func chooseModel(_ step: Step, controller: WorkspaceController?) {
        // Chooses the focused composer's model whose name contains `text`, or the first one.
        guard let composer = controller?.model?.composer else { return log("model: no conversation") }
        let entries = composer.modelEntries
        guard let entry = step.text.map({ text in entries.first { $0.name.localizedCaseInsensitiveContains(text) } }) ?? entries.first else {
            return log("model: no match among \(entries.count)")
        }
        composer.chooseModel(entry.selection)
        log("model \(entry.name) chosen=\(composer.selection == entry.selection)")
    }

    static func chooseDevice(_ step: Step, controller: WorkspaceController?) {
        guard let controller, let model = controller.model, let prefix = step.text,
              let contact = controller.windowStore.directory.peers.first(where: { $0.peerId.hasPrefix(prefix) }) else { return log("device: no match") }
        controller.moveNewConversation(model, to: contact.peerId)
        log("device \(controller.model.map { String($0.peer.prefix(8)) } ?? "-") draft=\(controller.model?.composer.draft.count ?? 0)")
    }

    static func dequeue(controller: WorkspaceController?) async {
        guard let model = controller?.model, let queue = model.snapshot?.followUp.queue else { return log("dequeue: no model") }
        for item in queue { model.changeQueue(.remove(id: item.id, expectedRevision: item.actions.remove.expectedRevision), source: "移除排队消息"); try? await Task.sleep(for: .milliseconds(600)) }
        log("dequeue \(queue.count)")
    }

    static func edit(_ step: Step, controller: WorkspaceController?) {
        // The newest editable user message containing `text`: `name` absent
        // opens the editor; `inPlace` or `fork` submits `placement` as the new text.
        guard let controller, let model = controller.model else { return log("edit: no model") }
        guard let current = model.snapshot else { return log("edit: no snapshot \(model.failure ?? "")") }
        let editable = current.followUp.editable.filter { $0.revision != nil }
        guard let id = editable.map(\.messageId).last(where: { id in
            step.text.map { needle in model.message(id).map { HistoryEdit(message: $0, inPlace: true, revision: "").text.contains(needle) } ?? false } ?? true
        }) else { return log("edit: none of \(editable.count) editable messages match") }
        model.beginEdit(id)
        guard let edit = model.editing else { return log("edit: editor did not open for \(id)") }
        log("edit open \(id) inPlace=\(edit.inPlace) attachments=\(edit.attachmentNames.count) editable=\(editable.count)")
        guard let name = step.name else { return }
        let placement: EditPlacement = name == "fork" ? .fork : .inPlace
        model.submitEdit(step.placement ?? edit.text, placement: placement) { controller.windowStore.open($0, .newTab) }
        log("edit submit \(name)")
    }

    static func fork(_ step: Step, controller: WorkspaceController?) {
        // The newest forkable turn whose user message contains `text`; `name: confirm` creates the branch.
        guard let controller, let model = controller.model else { return log("fork: no model") }
        guard let current = model.snapshot else { return log("fork: no snapshot \(model.failure ?? "")") }
        let turns = current.followUp.canFork ? current.transcriptTurns.filter(\.canFork) : []
        guard let turn = turns.last(where: { turn in
            step.text.map { needle in model.message(turn.userMessageId).map { HistoryEdit(message: $0, inPlace: true, revision: "").text.contains(needle) } ?? false } ?? true
        }) else { return log("fork: none of \(turns.count) forkable turns match") }
        model.forkRequest = turn.userMessageId
        log("fork request \(turn.userMessageId) forkable=\(turns.count)")
        if step.name == "confirm" { model.confirmFork { controller.windowStore.open($0, .newTab) }; log("fork confirm") }
    }

    static func find(_ step: Step, controller: WorkspaceController?) {
        // Searches the focused conversation as ⌘F does; `name` steps through the matches.
        guard let model = controller?.model else { return log("find: no model") }
        if step.name == "close" { model.find.shown = false; return log("find closed") }
        if let text = step.text { model.find.query = text }
        model.find.show()
        let matches = model.find.matches(in: model)
        if !matches.isEmpty, let direction = step.name.map({ $0 == "previous" ? -1 : 1 }) {
            model.find.index = (min(model.find.index, matches.count - 1) + direction + matches.count) % matches.count
            model.find.reveal(matches[model.find.index], in: model)
        }
        log("find \(model.find.query) matches=\(matches.count) index=\(model.find.index) rows=\(matches.prefix(4)) open=\(model.expandedBlocks.count)")
    }
}
#endif
