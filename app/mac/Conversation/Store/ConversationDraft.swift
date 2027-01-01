import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func setUnsentWorkingDirectory(_ path: String?) {
        guard isUnsentConversation, snapshot != nil else { return }
        updateCreationFailure()
        snapshot?.conversation.cwd = path
        snapshot?.conversation.creationProject = nil
        snapshot?.conversation.explicitWorkingDirectory = path != nil
        snapshot?.conversation.temporaryWorkingDirectory = nil
        composerEvents.send(.creationTargetChanged)
        refreshNextTurn()
    }
    func setUnsentProject(_ project: NewConversationProject) {
        guard isDraft, snapshot != nil else { return }
        updateCreationFailure()
        snapshot?.conversation.cwd = project.directories.first
        snapshot?.conversation.creationProject = project
        snapshot?.conversation.selectedProject = ComposerProjectSelection(id: .device(peerID: device.peerID, key: project.key), name: project.name)
        snapshot?.conversation.explicitWorkingDirectory = false
        snapshot?.conversation.temporaryWorkingDirectory = nil
        composerEvents.send(.creationTargetChanged)
        refreshNextTurn()
    }
    func setUnsentProjectSelection(_ selection: ComposerProjectSelection?, cwd: String?, native: NewConversationProject?, temporary: Bool = false) {
        guard isUnsentConversation, snapshot != nil else { return }
        updateCreationFailure()
        snapshot?.conversation.selectedProject = selection
        snapshot?.conversation.cwd = native?.directories.first ?? cwd
        snapshot?.conversation.creationProject = native
        snapshot?.conversation.explicitWorkingDirectory = false
        snapshot?.conversation.temporaryWorkingDirectory = temporary ? true : nil
        objectWillChange.send()
        composerEvents.send(.creationTargetChanged)
        refreshNextTurn()
    }
    var attachmentsDirectory: URL {
        (transport?.stateDirectory ?? FileManager.default.temporaryDirectory).appendingPathComponent("attachments", isDirectory: true)
    }
    func creationProjectKey(for runtimeID: String) -> String? {
        guard let draft = unsentConversation else { return nil }
        if let project = draft.creationProject { return project.key }
        guard draft.explicitWorkingDirectory != true, draft.temporaryWorkingDirectory != true,
              case .device(let peerID, let key)? = draft.selectedProject?.id,
              peerID == device.peerID,
              let choice = device.projectChoice(key, for: runtimeID), choice.canSelectProject else { return nil }
        return choice.project
    }
}
