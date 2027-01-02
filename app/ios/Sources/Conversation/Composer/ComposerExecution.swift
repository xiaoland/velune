/// User intent is per runtime. Display defaults come from NextTurn and never become explicit choices.

extension NextTurn {
    var effortObservationCaption: String? {
        if let level = previousEffortUnavailable {
            return L10n.text("新模型不支持上次的推理强度 {value}，已改用模型默认值", level)
        }
        if chosenEffortUnavailable, let level = choice.effort {
            return L10n.text("此模型不支持所选推理强度 {value}，请重新选择或沿用默认值", level)
        }
        switch effortStatus(observation: effortObservation) {
        case .unread: return L10n.text("尚未确认可选推理强度")
        case .retained: return L10n.text("显示上次读取的推理强度")
        case .failed:
            return L10n.text("无法读取推理强度：{value}", L10n.diagnostic(effortObservation?.failure?.cause.message ?? ""))
        case .empty: return L10n.text("此模型暂无可选推理档位")
        case .ready: return nil
        }
    }


    var unavailableModelLabel: String {
        let base = modelName ?? L10n.text("所选模型")
        return switch modelUnavailableReason {
        case .providerDisabled, .routeDisabled: L10n.text("{value}（已停用）", base)
        case .noAvailableMembers: L10n.text("{value}（无可用成员）", base)
        case .missing, nil: L10n.text("所选模型不可用")
        }
    }

    var unavailableModelMessage: String {
        switch modelUnavailableReason {
        case .providerDisabled, .routeDisabled:
            L10n.text("所选模型已停用。请启用对应提供商或模型路由，或重新选择模型。")
        case .noAvailableMembers:
            L10n.text("所选模型路由没有可用成员。请调整路由成员，或重新选择模型。")
        case .missing, nil:
            L10n.text("所选模型不可用，请重新选择。")
        }
    }
}

struct ComposerExecution {
    private(set) var runtime: String?
    private(set) var owner: String?
    private(set) var choices: [String: TurnChoice] = [:]
    private(set) var edited = false
    var pickedModels: Set<String> = []

    init() {}

    init(restoring state: ComposerState, defaultRuntime: String) {
        let shared = state.sharedTarget?.choices ?? state.unboundTarget
        runtime = shared?.runtimeId
        owner = shared?.runtimeOwnerId
        edited = shared?.choiceEdited ?? false
        guard shared?.choiceEdited != false else { return }
        pickedModels = state.pickedModels ?? []
        choices = state.choices ?? [runtime ?? defaultRuntime: .init(model: state.selection, effort: nil, permissionMode: nil)]
    }

    init(_ target: ComposerTargetChoices, localOwner: String?, previous: ComposerExecution? = nil) {
        runtime = target.runtimeId
        owner = target.runtimeOwnerId
        edited = target.choiceEdited
        choices = Dictionary(uniqueKeysWithValues: target.choices.filter { $0.ownerId == localOwner }.map { ($0.runtimeId, $0.choice) })
        if let previous {
            pickedModels = previous.pickedModels.filter { id in
                choices[id]?.model != nil && previous.choices[id]?.model == choices[id]?.model
            }
        }
    }

    mutating func select(_ runtime: String, owner: String?) {
        self.runtime = runtime
        self.owner = owner
        edited = true
    }

    mutating func change(_ runtime: String, owner: String?, _ update: (inout TurnChoice) -> Void) {
        self.owner = owner
        edited = true
        update(&choices[runtime, default: .init(model: nil, effort: nil, permissionMode: nil)])
    }

    func merging(with shared: ComposerTargetChoices?, localOwner: String?) -> ComposerTargetChoices {
        var values = shared?.choices.filter { $0.ownerId != localOwner } ?? []
        for (id, choice) in choices.sorted(by: { $0.key < $1.key }) {
            values.append(.init(ownerId: localOwner ?? "", runtimeId: id, choice: choice))
        }
        return normalizeComposerTargetChoices(choices: .init(
            runtimeId: runtime, runtimeOwnerId: runtime == nil ? nil : owner ?? localOwner,
            choices: values, choiceEdited: edited))
    }
}

/// Only acknowledge a write for the choices that were sent. Edits made in flight
/// remain pending against the revision returned by that write.
struct ComposerTargetSync {
    private(set) var shared: ComposerTarget?
    private(set) var pending = false
    private(set) var baseline: UInt64?
    private(set) var writeFailed = false
    private var observed: UInt64?

    mutating func restore(_ state: ComposerState) {
        shared = state.sharedTarget.map(normalized)
        observed = shared?.revision
        pending = state.targetPending ?? false
        baseline = state.targetBaseline
    }

    mutating func markEdited() {
        baseline = observed ?? shared?.revision
        pending = true
    }

    mutating func failed() { writeFailed = true }

    mutating func saved(_ target: ComposerTarget, sent: ComposerTargetChoices, current: ComposerTargetChoices) {
        shared = target
        observed = target.revision
        writeFailed = false
        pending = current != sent
        baseline = pending ? target.revision : nil
    }

    mutating func observe(_ target: ComposerTarget, current: ComposerTargetChoices) -> Bool {
        if let observed, target.revision < observed { return false }
        observed = target.revision
        let value = normalized(target)
        if pending {
            guard value.choices == current else { return false }
            pending = false
            baseline = nil
            writeFailed = false
        }
        shared = value
        return true
    }

    mutating func promote(_ target: ComposerTarget, sent: ComposerTargetChoices) -> Bool {
        observed = target.revision
        let value = normalized(target)
        if pending {
            baseline = value.choices == normalizeComposerTargetChoices(choices: sent) ? target.revision : nil
            return false
        }
        shared = value
        return true
    }

    mutating func importing(_ choices: ComposerTargetChoices, into context: ComposerContextKey) {
        shared = normalized(.init(context: context, revision: shared?.revision ?? 0, choices: choices))
    }

    private func normalized(_ target: ComposerTarget) -> ComposerTarget {
        .init(context: target.context, revision: target.revision, choices: normalizeComposerTargetChoices(choices: target.choices))
    }
}

struct ComposerNextTurnInputs: Equatable {
    let prepared: PreparedComposerTarget
    let choices: ComposerTargetChoices
    var catalog: RuntimeModelCatalog?
    let window: ComposerRuntimeChoice?
    let application: RuntimeComposerChoices?
    let reuse: Bool
}

@MainActor
extension ConversationComposerSession {
    var modelEntries: [RuntimeModel] { nextTurn?.models ?? (peer == "preview" ? catalog.models : catalog.models(for: runtimeID) ?? []) }
    var shownModel: ModelSelection? { nextTurn.map(\.model) ?? selection }
    var shownPermission: String? { nextTurn.map { $0.permissionMode?.id } ?? chosenPermission }
    var effortOptions: [String] { nextTurn?.efforts ?? [] }
    func submissionChoice(for runtime: String) -> TurnChoice? {
        guard let plan = executionPlan, plan.next.runtimeId == runtime else { return nil }
        return plan.next.deliveryChoice
    }

    var effectiveEffort: String? { nextTurn?.effectiveEffort }
    var effortReady: Bool { nextTurn?.effortReady == true }
    var needsModelForEffort: Bool { nextTurn?.chosenEffortUnavailable == true }
    var permissionOptions: [PermissionMode] { nextTurn?.permissionModes ?? [] }
    var chosenEffort: String? { submissionChoice(for: runtimeID)?.effort }
    var chosenPermission: String? { submissionChoice(for: runtimeID)?.permissionMode }
}

@MainActor final class ComposerExecutionConfirmations {
    private struct Confirmation {
        let ticket: ComposerExecutionSubmission
        let complete: () -> Void
    }

    private var submissions: [String: Confirmation] = [:]

    func track(_ id: String, inputID: String, ownerID: String, runtime: String,
               complete: @escaping () -> Void) -> (ConversationSummary) -> Void {
        let ticket = ComposerExecutionSubmission(submissionId: id, inputId: inputID, ownerId: ownerID, runtimeId: runtime)
        submissions[id] = Confirmation(ticket: ticket, complete: complete)
        return { [weak self] identity in
            guard ticket.confirm(conversationId: identity.id, runtimeId: identity.runtimeId) else { return }
            self?.submissions[id] = nil
            complete()
        }
    }

    func recover(in state: ComposerInputState) {
        guard !submissions.isEmpty else { return }
        for creation in state.creations {
            guard let id = creation.submissionId, let confirmation = submissions[id],
                  confirmation.ticket.recover(creation: creation) else { continue }
            submissions[id] = nil
            confirmation.complete()
        }
    }
}
