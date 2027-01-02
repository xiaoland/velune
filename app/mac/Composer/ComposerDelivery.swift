import AppKit
import Foundation
import VeluneBindings

extension ComposerContext {
    enum SubmissionContext {
        case draft
        /// Menu validation must not read attachment files on the main thread.
        case menu
        /// The shared slash rule has confirmed an empty draft after token removal.
        case afterCommand
    }

    func submission(for context: SubmissionContext = .draft) -> ComposerSubmission {
        let check: AttachmentCheck = context == .menu ? .cached : .verify
        let input = ComposerSubmission.Input(
            hasContent: (context != .afterCommand && !model.isEmpty) || !model.attachments.isEmpty ||
                        editingTarget?.retainedAttachments.isEmpty == false,
            isComposing: model.isComposing)
        if let editingTarget {
            return input.idle(canSend: editingTarget.enabled && inputIssue(attachments: check) == nil &&
                              (nextTurn?.canStart == true || editingTarget.allowsUnavailableModel))
        }
        if tab.continuationPreparation != nil { return .pending(.sending) }
        if store.isStopping { return .stopping }
        if let pending = store.composerRequest { return .pending(pending) }
        let issue = inputIssue(attachments: check)
        let inputAllowed = issue == nil
        let configured = nextTurn?.canStart == true && inputAllowed
        if store.inputAccess == .externalQueue { return input.duringTurn(canQueue: inputAllowed && store.canQueue) }
        if store.followUp.contextPreparation != nil || store.isGenerating || store.followUp.isCompacting {
            return input.duringTurn(canQueue: configured && store.canQueue)
        }
        guard store.canSend else { return .blocked }
        return input.idle(canSend: configured && (store.allowsAttachments || model.attachments.isEmpty),
                          canResume: configured && store.canResume(next: nextTurn))
    }

    var canSteer: Bool { canSteer(attachments: .verify) }
    func canSteer(attachments check: AttachmentCheck) -> Bool {
        editingTarget == nil && store.deferredPeer == nil && store.canSteer && store.composerRequest == nil && tab.continuationPreparation == nil
            && !model.isComposing && (!model.isEmpty || !model.attachments.isEmpty) && attachmentIssue(check) == nil
    }

    var canResume: Bool {
        let issue = inputIssue
        return editingTarget == nil && issue == nil && nextTurn?.canStart == true && store.canResume(next: nextTurn)
    }
    func resume() {
        if presentAvailabilityPrompt() { return }
        if canResume { store.continueTurn(next: nextTurn) }
    }

    var offersDailyException: Bool {
        guard !usesOwnerSettings, editingTarget == nil, !store.isSideChat, case .managed? = nextTurn?.deliveryModel else { return false }
        return composerAccountQuotas.contains { entry in
            entry.limits.contains { rule in
                rule.dailyPercent != nil && entry.windows.contains { $0.id == rule.windowId }
            }
        }
    }

    func send() { send(ignoreDailyLimit: false) }

    func send(ignoreDailyLimit: Bool) {
        if ignoreDailyLimit && !offersDailyException { return }
        guard editingTarget == nil else { return }
        let composer = model
        store.captureComposerTarget(composer.id)
        guard submission().canSubmitDraft, store.allowsAttachments || composer.attachments.isEmpty else { return }
        if presentAvailabilityPrompt() { return }
        if let peer = store.deferredPeer, let hub = DeviceHub.shared,
           let snapshot = store.snapshot, let id = store.loadedConversationID {
            guard composer.attachments.isEmpty else {
                store.presentOperationNotice(L10n.text("重新连接后才能发送本机附件"))
                return
            }
            let submitted = composer.captureDraft()
            let request = submitted.message(next: nextTurn)
            let externalQueue = store.inputAccess == .externalQueue
            guard let runtime = externalQueue ? snapshot.contextRuntimeID : nextTurn?.runtimeId else { return }
            let selection = externalQueue ? nil : nextTurn?.deliveryModel
            var turn = externalQueue ? ComposedTurn(text: request.text, effort: nil, permissionMode: nil, attachments: [])
                : store.composedTurn(text: request.text, attachments: [], runtimeID: runtime)
            turn.ignoreDailyLimit = ignoreDailyLimit
            let command: VeluneBindings.Command
            let source = snapshot.conversation.runtimeID
            if store.canQueue {
                let add = SendQueueOperation.add(sourceRuntimeId: source, targetRuntimeId: runtime,
                                                 selection: selection, turn: turn)
                command = .editSendQueue(submissionId: nil, runtimeId: snapshot.contextRuntimeID, conversationId: id, operation: add)
            } else {
                guard store.canSend else { return }
                command = .sendTurn(submissionId: nil, sourceRuntimeId: source, conversationId: id,
                                    targetRuntimeId: runtime, selection: selection, turn: turn)
            }
            let pending = PendingDelivery(.queue)
            store.beginDelivery(pending)
            hub.deferAction(peer: peer, title: snapshot.conversation.title, command: command) { [store] saved in
                store.finishDelivery(pending)
                if saved { submitted.clearIfUnchanged() }
                else { store.recordProblem(hub.failure ?? L10n.text("未执行")) }
            }
            return
        }
        if !usesOwnerSettings, !(store.followUp.contextPreparation != nil && store.canQueue),
           let target = nextTurn, tab.prepareContinuationIfNeeded(using: composer, target: target, ignoreDailyLimit: ignoreDailyLimit) { return }
        let submitted = composer.captureDraft()
        var request = submitted.message(next: nextTurn)
        request.ignoreDailyLimit = ignoreDailyLimit
        if store.canQueue {
            _ = store.submit(request, via: .queue, input: composer)
            return
        }
        guard store.canSend else { return }
        let usesLocalInput = store.isPreview || store.isSideChat
        let sourceID = store.loadedConversationID
        let requestedTarget = request.next
        request.onNotSent = { [weak tab, weak store, weak composer] error in
            guard submissionNeedsContextPreparation(code: AppProblem.failure(error).code ?? ""),
                  let tab, let store, let composer, let requested = requestedTarget, let current = store.nextTurn,
                  store.loadedConversationID == sourceID, composer.savedDraft.text == submitted.draft.text,
                  current.runtimeId == requested.runtimeId, current.model == requested.model,
                  current.effectiveEffort == requested.effectiveEffort, current.permissionMode == requested.permissionMode
            else { return false }
            return tab.prepareContinuationIfNeeded(using: composer, target: requested, afterProviderRejection: true,
                                                   ignoreDailyLimit: ignoreDailyLimit)
        }
        if usesLocalInput { request.onAccepted = { submitted.clearIfUnchanged() } }
        let admission = store.submit(request, via: .send(input: composer)) { outcome in
            if usesLocalInput, case .accepted = outcome { submitted.clearIfUnchanged() }
        }
        guard admission == .started else { return }
        tab.scrollRequest &+= 1
    }

    func steer() {
        guard editingTarget == nil else { return }
        guard store.followUp.canSteer else { return send() }
        guard canSteer else { return }
        let submitted = model.captureDraft()
        let request = submitted.message(next: nextTurn)
        let admission = store.submit(request, via: .steer, input: model)
        if admission == .started { tab.scrollRequest &+= 1 }
    }
}

private extension ComposerContext {
    func presentAvailabilityPrompt() -> Bool {
        if editingTarget != nil { return false }
        guard availabilityIssue != nil else { return false }
        guard let window = ConversationWindowModel.owning(tab: tab.id)?.window else { return true }
        if let environment = store.device.disabledEnvironment(for: nextTurnAgentID) {
            let agent = store.device.runtimeInstances.first { $0.id == nextTurnAgentID }?.name ?? L10n.text("代理")
            ToolUI.confirm(in: window, title: L10n.text("运行环境已停用"),
                detail: L10n.text("代理「{0}」位于已停用的运行环境「{1}」，不能开始新轮次。其他配置会保留，启用后请再次发送。", agent, environment.localizedName),
                action: L10n.text("启用运行环境")) { [device = store.device] in
                    device.setAgentRuntimeEnabled(environment, true)
                }
            return true
        }
        guard promptsForUnavailableModel else { return false }
        let model = nextTurn?.modelName ?? L10n.text("所选模型")
        if let object = disabledModelObject {
            let title = switch object {
            case .provider: L10n.text("提供商已停用")
            case .route: L10n.text("模型路由已停用")
            }
            let detail = switch nextTurn?.modelUnavailableReason {
            case .noAvailableMembers:
                L10n.text("模型路由「{0}」没有可用成员，因为「{1}」已停用。其他配置会保留，启用后请再次发送。", model, object.title)
            default:
                L10n.text("「{0}」已停用，模型「{1}」不能开始新轮次。其他配置会保留，启用后请再次发送。", object.title, model)
            }
            ToolUI.confirm(in: window, title: title, detail: detail, action: object.enableTitle) { [device = store.device] in
                object.enable(on: device)
            }
        } else {
            ToolUI.confirm(in: window, title: L10n.text("模型不可用"),
                detail: L10n.text("模型路由「{value}」没有可用成员。请在模型路由设置中调整成员后再次发送。", model),
                action: L10n.text("知道了")) {}
        }
        return true
    }
}

private extension ComposerModel.CapturedDraft {
    func message(next: NextTurn?) -> MessageSubmission {
        MessageSubmission(text: draft.text.trimmingCharacters(in: .whitespacesAndNewlines),
                          attachments: draft.attachments.map(\.path), next: next)
    }
}
