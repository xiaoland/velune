import Foundation
import VeluneBindings

struct WindowExecutionChoice: Codable, Equatable {
    let peerID: String?
    let runtimeID: String
    let choice: TurnChoice?
    let project: ComposerProjectSelection?
    let temporary: Bool
}

struct ProjectExecutionTarget: Codable, Equatable {
    let peerID: String?
    let agentID: String

    @MainActor func matches(device: DeviceStore, agentID: String) -> Bool {
        peerID == device.peerID && self.agentID == agentID
    }
}

struct SavedProjectExecutionTarget: Codable, Equatable {
    let project: ComposerProjectID
    let target: ProjectExecutionTarget
}

@MainActor final class WindowExecutionHistory {
    var choice: WindowExecutionChoice?
    var projects: [ComposerProjectID: ProjectExecutionTarget] = [:]
    let order = ComposerExecutionOrder()

    func record(_ value: WindowExecutionChoice, event: ComposerExecutionEvent) -> Bool {
        guard order.acceptWindow(event: event) else { return false }
        choice = value
        if let project = value.project {
            projects[project.id] = ProjectExecutionTarget(peerID: value.peerID, agentID: value.runtimeID)
        }
        return true
    }
}

extension ConversationWindowModel {
    func watchExecution(of store: ConversationStore) {
        store.windowExecutionOrder = executionHistory.order
        store.onExecutionEvent = { [weak self, weak device = store.device] event, value, choice in
            guard let device else { return }
            let picked = device.recordApplicationExecution(choice, event: event)
            guard let self, !self.closed else { return }
            if picked, let project = value.project {
                self.rememberApplicationProjectTarget(for: project.id, device: device, agentID: value.runtimeID)
            }
            if self.executionHistory.record(value, event: event) { self.persistWorkspace() }
        }
    }

    func inheritedExecution() -> (DeviceStore, WindowExecutionChoice, ComposerProject.Workspace?)? {
        guard let choice = executionHistory.choice else { return nil }
        let target = choice.peerID == application.peerID ? application : hub?.store(for: choice.peerID ?? "")
        guard let target, let runtime = target.enabledRuntimeInstances.first(where: { $0.id == choice.runtimeID }) else { return nil }
        let project = choice.project.flatMap { aggregated.composerProjectCatalog[$0.id] }
        return (target, choice, project?.workspace(on: target, agent: runtime))
    }
}

extension ConversationStore {
    private func executionChoice(_ choice: RuntimeComposerChoices) -> WindowExecutionChoice {
        let target = unsentConversation
        return WindowExecutionChoice(peerID: device.peerID, runtimeID: choice.runtimeId, choice: choice.lastChosen,
                                     project: target?.selectedProject,
                                     temporary: target?.temporaryWorkingDirectory == true || target?.explicitWorkingDirectory == true)
    }

    func noteExecutionEdit(runtimeID: String? = nil, waitForPlan: Bool = false) {
        guard isUnsentConversation, let runtime = runtimeID ?? nextTurnAgentID ?? unsentConversation?.runtimeID else { return }
        executionEdits.request(peerId: device.peerID, runtimeId: runtime, window: windowExecutionOrder,
                               application: device.composerExecutionOrder)
        if !waitForPlan, let nextTurn { resolveExecutionEdit(nextTurn) }
    }

    func resolveExecutionEdit(_ next: NextTurn) {
        guard isUnsentConversation, let update = executionEdits.resolve(next: next) else { return }
        let value = executionChoice(update.choice)
        windowExecutionChoice = value
        onExecutionEvent?(update.event, value, update.choice)
    }

    func pinExecutionEdit(_ choice: RuntimeComposerChoices) {
        windowExecutionChoice = executionChoice(choice)
        noteExecutionEdit(runtimeID: choice.runtimeId, waitForPlan: true)
    }

    func executionConfirmation(_ next: NextTurn, submission: String, input: ComposerModel?) -> ((ConversationSummary) -> Void)? {
        guard let update = captureComposerExecution(peerId: device.peerID, next: next), let record = onExecutionEvent else { return nil }
        let value = executionChoice(update.choice)
        return device.composerInputs.trackExecutionCreation(submission, input: input?.id, runtime: update.choice.runtimeId) {
            record(update.event, value, update.choice)
        }
    }
}
