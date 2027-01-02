import Combine
import Foundation
import VeluneBindings

/// Retained attachments belong to this exact queue revision. Only new files
/// are uploaded as part of the turn.
struct QueuedMessageReplacement {
    let address: ConversationAddress
    let messageID: String
    let expectedRevision: UInt64
    let targetRuntimeID: String
    let selection: ModelSelection?
    let retainedAttachments: [UInt32]
    let turn: ComposedTurn

    enum Outcome { case saved, failed(String) }

    var operation: SendQueueOperation {
        .replace(id: messageID, expectedRevision: expectedRevision, targetRuntimeId: targetRuntimeID,
                 selection: selection, retainedAttachments: retainedAttachments, turn: turn)
    }
}

enum QueuedDeliveryResolution { case retry, discard }

@MainActor final class QueuedMessageEditingSession: ObservableObject, Identifiable {
    let id = UUID()
    let store: ConversationStore
    let editor = ComposerModel()
    private let address: ConversationAddress
    private let messageID: String
    private let captured: QueuedMessageEditContext
    private let originalChoice: TurnChoice
    @Published private(set) var retained: [ComposerRetainedAttachment]
    @Published private var choices: ConversationChoices
    @Published private(set) var saving = false
    @Published private(set) var failure: String?

    init?(store: ConversationStore, messageID: String) {
        guard let address = store.loadedAddress,
              let message = store.followUp.queue.first(where: { $0.id == messageID }),
              message.actions.edit.enabled,
              let context = message.editContext else { return nil }
        self.store = store
        self.address = address
        self.messageID = messageID
        self.captured = context
        let original = TurnChoice(model: context.selection, effort: context.effort, permissionMode: context.permissionMode)
        self.originalChoice = original
        self.choices = ConversationChoices(runtimeID: context.runtimeId, choices: [context.runtimeId: original])
        self.retained = message.attachments.enumerated().map { index, path in
            let name = URL(fileURLWithPath: path.replacingOccurrences(of: "\\", with: "/")).lastPathComponent
            return ComposerRetainedAttachment(id: UInt32(index), name: name)
        }
        editor.attach(store, policy: .messageEdit)
        editor.receiveDraft(.init(text: message.text, attachments: []))
    }

    private var runtimeID: String { choices.runtimeID ?? captured.runtimeId }
    private var choice: TurnChoice { choices.choice(for: runtimeID) }
    private var executionChanged: Bool { runtimeID != captured.runtimeId || choice != originalChoice }
    private var preparation: ContextPreparation? {
        guard let value = store.followUp.contextPreparation, value.queuedMessageId == messageID else { return nil }
        return value
    }
    var executionLocked: Bool { preparation != nil }

    private var next: NextTurn {
        let runtime = store.device.runtimeInstances.first { $0.id == runtimeID }
        let catalog = store.modelCatalog(for: runtimeID)?.planningObservation
        var target = resolveObservedNextTurn(input: NextTurnInput(
            runtimeId: runtimeID, runtimeType: store.device.runtimeTypes.first { $0.id == runtime?.typeId },
            providers: store.device.gateway.providers, catalog: nil, kept: choice,
            newConversation: .chosen(choice: TurnChoice()), routes: store.device.gateway.routes), observation: catalog)
        if !executionChanged { target.effectiveEffort = originalChoice.effort }
        return target
    }

    var issue: String? {
        guard store.loadedAddress == address, store.selectedAddress == nil || store.selectedAddress == address,
              let current = store.followUp.queue.first(where: { $0.id == messageID }),
              current.actions.edit.enabled,
              let context = current.editContext else {
            return L10n.text("这条消息已开始发送或已离开队列。你仍可复制修改后的内容。")
        }
        guard context.revision == captured.revision else {
            return L10n.text("这条消息已在另一处修改。请重新打开编辑，当前内容仍可复制。")
        }
        if executionChanged {
            if executionLocked { return L10n.text("上下文准备已锁定执行配置。恢复原配置后仍可保存正文和附件。") }
            if !store.device.enabledRuntimeInstances.contains(where: { $0.id == runtimeID }) { return L10n.text("所选代理不可用。") }
            let target = next
            if target.chosenPermissionUnavailable { return L10n.text("所选权限模式不可用，请重新选择") }
            if target.chosenModelUnavailable { return L10n.text("所选模型不可用，请重新选择。") }
            if let issue = store.effortPreparationIssue(for: target) { return issue }
        }
        if editor.attachments.contains(where: { !FileManager.default.isReadableFile(atPath: $0.path) }) {
            return L10n.text("有新增附件无法读取，请重新添加或移除该附件。")
        }
        return nil
    }

    var noticeText: String? {
        failure ?? issue ?? (executionLocked ? L10n.text("执行配置已用于准备上下文，仍可修改正文和附件。") : nil)
    }

    var canSave: Bool {
        !saving && !store.isChangingSendQueue && !store.isShuttingDown && issue == nil &&
            !editor.isComposing && (!editor.isEmpty || !retained.isEmpty || !editor.attachments.isEmpty)
    }
    var replacement: QueuedMessageReplacement? {
        guard canSave else { return nil }
        let turn = store.composedTurn(text: editor.submission, attachments: editor.attachments.map(\.path),
                                      runtimeID: runtimeID, choice: executionChanged ? next.deliveryChoice ?? choice : choice)
        return QueuedMessageReplacement(address: address, messageID: messageID, expectedRevision: captured.revision,
                                        targetRuntimeID: runtimeID, selection: choice.model,
                                        retainedAttachments: retained.map(\.id), turn: turn)
    }
    var needsOriginalConfiguration: Bool { executionLocked && executionChanged }
    func restoreOriginalConfiguration() {
        choices = ConversationChoices(runtimeID: captured.runtimeId, choices: [captured.runtimeId: originalChoice])
    }
    func removeRetained(_ id: UInt32) {
        guard !saving else { return }
        retained.removeAll { $0.id == id }
    }
    func loadCatalog() { store.loadModelCatalog(runtimeID: runtimeID) }

    private func retainedModelName(in target: NextTurn) -> String? {
        guard !executionChanged, let selection = originalChoice.model,
              runtimeModelEntry(selection: selection, models: target.models) == nil else { return nil }
        switch selection {
        case .native(_, let modelID):
            return modelID
        case .managed(let key):
            let gateway = store.device.gateway
            if let route = gateway.routes.first(where: { $0.recordKey == key }) {
                return route.name
            }
            for provider in gateway.providers {
                if let model = provider.models.first(where: { $0.recordKey == key }) {
                    return L10n.text("{0}（{1}）", model.displayName, provider.name)
                }
            }
            return L10n.text("原排队模型")
        }
    }

    func target(cancel: (() -> Void)? = nil) -> ComposerEditingTarget {
        let next = self.next
        return ComposerEditingTarget(nextTurn: next, issue: issue, enabled: canSave,
                              submitTitle: saving ? L10n.text("正在保存…") : L10n.text("保存修改"),
                              chooseRuntime: { [weak self] id in self?.chooseRuntime(id) },
                              chooseModel: { [weak self] model in self?.chooseModel(model) },
                              chooseEffort: { [weak self] effort in self?.updateChoice { $0.effort = effort } },
                              choosePermissionMode: { [weak self] mode in self?.updateChoice { $0.permissionMode = mode } },
                              presentedNotice: noticeText,
                              editable: !saving, cancel: cancel, canCancel: !saving,
                              recordedModelName: retainedModelName(in: next),
                              allowsExecutionChanges: !executionLocked, allowsUnavailableModel: !executionChanged,
                              retainedAttachments: retained,
                              removeRetainedAttachment: { [weak self] id in self?.removeRetained(id) })
    }
    var target: ComposerEditingTarget { target(cancel: nil) }

    private func chooseRuntime(_ id: String) {
        guard !saving, !executionLocked else { return }
        choices.runtimeID = id
        loadCatalog()
    }
    private func chooseModel(_ model: ModelSelection?) {
        updateChoice {
            if $0.model != model { $0.effort = nil }
            $0.model = model
        }
    }
    private func updateChoice(_ change: (inout TurnChoice) -> Void) {
        guard !saving, !executionLocked else { return }
        var updated = choice
        change(&updated)
        choices.choices[runtimeID] = updated
    }
    func save(onSaved: @escaping () -> Void) {
        guard let replacement else { return }
        saving = true
        failure = nil
        store.replaceQueued(replacement) { [weak self] outcome in
            guard let self else { return }
            saving = false
            switch outcome {
            case .saved: onSaved()
            case .failed(let detail): failure = detail
            }
        }
    }
}
