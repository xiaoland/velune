import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    var editableSessionOptions: [AcpConfigOption] {
        guard var options = sessionOptions else { return [] }
        if let model = options.firstIndex(where: { $0.category == "model" }) { options.remove(at: model) }
        return options
    }
    var canChangeSessionOptions: Bool { inputAccess == .editable && !isGenerating && !submissionInProgress && pendingOperations[.sessionOption] == nil && !isShuttingDown }
    private var acpCompactionTarget: (runtime: RuntimeInstance, model: ModelSelection)? {
        guard let runtimeID = snapshot?.contextRuntimeID,
              let runtime = device.runtimeInstances.first(where: { $0.id == runtimeID && $0.typeId.usesACPClient }),
              let sessionOptions, let model = acpSessionModel(options: sessionOptions) else { return nil }
        return (runtime, model)
    }
    var acpAutoCompactionOptions: [AcpConfigOption] {
        guard acpCompactionTarget != nil else { return [] }
        return editableSessionOptions.filter { canBindAcpAutoCompactionOption(option: $0) }
    }
    var acpAutoCompactionSetting: AutoCompactionSetting? {
        guard let target = acpCompactionTarget,
              let entries = try? runtimeModelAutoCompactions(runtime: target.runtime) else { return nil }
        return entries.first { $0.model == target.model }?.setting
    }
    func acpAutoCompactionModel(runtimeID: String, selectedModel: ModelSelection?) -> ModelSelection? {
        guard let target = acpCompactionTarget, target.runtime.id == runtimeID,
              selectedModel == nil || target.model == selectedModel else { return nil }
        return target.model
    }
    func saveAcpAutoCompaction(_ setting: AutoCompactionSetting?, runtimeID: String, model: ModelSelection) {
        guard canChangeSessionOptions, let target = acpCompactionTarget,
              target.runtime.id == runtimeID, target.model == model else { return }
        if let setting {
            guard case let .acp(optionID, value) = setting,
                  acpAutoCompactionOptions.contains(where: {
                      $0.id == optionID && acpAutoCompactionAccepts(option: $0, value: value)
                  }) else { return }
        }
        device.saveRuntimeModelAutoCompaction(runtimeID: target.runtime.id, model: target.model, setting: setting) {
            [weak self] result in
            if case .success = result { self?.objectWillChange.send() }
        }
    }
    func setSessionOption(_ option: AcpConfigOption, value: AcpConfigValue) {
        guard canChangeSessionOptions, value != option.value, let runtimeID = snapshot?.contextRuntimeID, let conversationID = loadedConversationID, let transport else { return }
        enqueue(.sessionOption, { try transport.setSessionOption(runtimeID: runtimeID, conversationID: conversationID, optionID: option.id, value: value) }) { [weak self] options in
            guard let self, self.loadedConversationID == conversationID, self.snapshot?.contextRuntimeID == runtimeID else { return }
            self.updateSessionOptions(options)
        }
    }
    func refreshSessionOptions() {
        guard let value = snapshot, !isDraft, !isPreview, let transport,
              let typeID = device.runtimeInstances.first(where: { $0.id == value.contextRuntimeID })?.typeId,
              device.runtimeTypes.first(where: { $0.id == typeID })?.sessionOptions == true else {
            if sessionOptions != nil { updateSessionOptions(nil) }; sessionOptionsKey = nil; return
        }
        let prefix = "\(value.conversation.id)|\(value.contextRuntimeID)|"
        let key = prefix + "\(value.runState)"
        guard key != sessionOptionsKey else { return }
        if sessionOptionsKey?.hasPrefix(prefix) != true { updateSessionOptions(nil) }
        sessionOptionsKey = key
        let runtimeID = value.contextRuntimeID, conversationID = value.conversation.id
        performOnQueue { [weak self] in
            let options = (try? transport.sessionOptions(runtimeID: runtimeID, conversationID: conversationID))
            DispatchQueue.main.async {
                guard let self, self.sessionOptionsKey == key else { return }
                let becameLive = self.sessionOptions == nil && options != nil
                self.updateSessionOptions(options)
                if becameLive, self.modelCatalog(for: runtimeID)?.models != nil {
                    self.loadModelCatalog(runtimeID: runtimeID, force: true)
                }
            }
        }
    }
}
