import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func openTranscriptFile(_ message: DeliveredMessage, _ source: TranscriptFileSource, in window: NSWindow?) {
        if case .link(let href) = source, let transport, transport.isRemote, let snapshot {
            let runtime = snapshot.contextRuntimeID
            let conversation = snapshot.conversation.id
            let reference = HistoryPageMessageReference(id: message.id, stamp: message.stamp)
            LinkedFileController.present(in: window) {
                try transport.openTranscriptLink(runtimeID: runtime, conversationID: conversation, message: reference, href: href)
            }
            return
        }
        readTranscriptFile(message, source) { [weak self] result in
            switch result {
            case .success(let url):
                if !NSWorkspace.shared.open(url) { self?.recordProblem(L10n.text("系统无法打开该文件"), source: L10n.text("打开转录文件")) }
            case .failure(let error): self?.recordProblem(error, source: L10n.text("打开转录文件"))
            }
        }
    }

    func readTranscriptFile(_ message: DeliveredMessage, _ source: TranscriptFileSource, completion: @escaping (Result<URL, Error>) -> Void) {
        guard let transport, let snapshot else { completion(.failure(TransportError.unavailable)); return }
        let runtimeID = snapshot.contextRuntimeID
        let conversationID = snapshot.conversation.id
        let reference = HistoryPageMessageReference(id: message.id, stamp: message.stamp)
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { try transport.openTranscriptFile(runtimeID: runtimeID, conversationID: conversationID, message: reference, source: source) }
            DispatchQueue.main.async { completion(result) }
        }
    }

    func agentFileCompletion(runtimeID: String) -> WorkingDirectoryFiles.Request? {
        guard let transport else { return nil }
        let conversationID = isUnsentConversation ? nil : snapshot?.conversation.id
        let directory = if isUnsentConversation { snapshot?.conversation.cwd }
            else if snapshot?.contextRuntimeID != runtimeID { device.projectChoice(snapshot?.conversation.cwd ?? "", for: runtimeID)?.directories.first }
            else { nil as String? }
        guard conversationID != nil || directory != nil else { return nil }
        guard directory != nil || snapshot?.contextRuntimeID == runtimeID else { return nil }
        return WorkingDirectoryFiles.Request(transport: transport, configuration: device.configurationRevision,
                                             runtimeID: runtimeID, conversationID: conversationID, directory: directory)
    }

    func readWorkingChanges(_ apply: @escaping (Result<WorkingChanges, Error>) -> Void) {
        guard !isShuttingDown else { apply(.failure(TransportError.quitting)); return }
        guard let transport else { apply(.failure(TransportError.unavailable)); return }
        guard let conversation = snapshot?.conversation, !isDraft else {
            apply(.failure(TransportError.rejected(L10n.text("请先打开具有工作目录的会话。")))); return
        }
        DispatchQueue.global(qos: .utility).async {
            let result = Result { try transport.workingChanges(runtimeID: conversation.runtimeID, conversationID: conversation.id) }
            DispatchQueue.main.async { apply(result) }
        }
    }
    func readWorkingBranch(_ apply: @escaping (String?) -> Void) {
        guard !isPreview, !isShuttingDown, let transport, let conversation = snapshot?.conversation, !isDraft else { apply(nil); return }
        DispatchQueue.global(qos: .utility).async {
            let branch = (try? transport.workingBranch(runtimeID: conversation.runtimeID, conversationID: conversation.id)) ?? nil
            DispatchQueue.main.async { apply(branch) }
        }
    }
    func readFileDiff(path: String, _ apply: @escaping (Result<FileDiff, Error>) -> Void) {
        guard !isShuttingDown else { apply(.failure(TransportError.quitting)); return }
        guard let transport else { apply(.failure(TransportError.unavailable)); return }
        guard let conversation = snapshot?.conversation, !isDraft else {
            apply(.failure(TransportError.rejected(L10n.text("请先打开具有工作目录的会话。")))); return
        }
        DispatchQueue.global(qos: .utility).async {
            let result = Result { try transport.fileDiff(runtimeID: conversation.runtimeID, conversationID: conversation.id, path: path) }
            DispatchQueue.main.async { apply(result) }
        }
    }
}
