import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func organize(_ targets: [Conversation], _ change: ConversationOrganizationChange) {
        if case .moveToProject(let path) = change {
            organizeProjectMove(targets, selection: path.map { .assign(projectId: $0) })
            return
        }
        guard canManageConversations, !targets.isEmpty, let transport else { return }
        let references = targets.map { target in
            ConversationReference(runtimeId: target.runtimeID, conversationId: target.id, nativeReadState: target.nativeReadState,
                                  displayedActivityUnixMs: change == .markRead && target.nativeReadState == nil && target.contentVersion == nil ? target.updatedAtUnixMs : nil,
                                  displayedContentVersion: change == .markRead ? target.contentVersion : nil)
        }
        device.manageConversations(source: L10n.text("整理会话"), ids: Set(targets.map(\.id)), operation: {
            try transport.organizeConversations(references, change)
        }, completedIDs: { $0.completedConversationIDs }) { [weak device] receipt in
            if let snapshot = receipt.listing.managementSnapshot { device?.applyList(snapshot) }
            let completed = receipt.completedConversationIDs
            device?.rememberOrganization(targets.filter { completed.contains($0.id) }, change)
            device?.appendProblems(receipt.managementProblems(titles: Dictionary(targets.map { ($0.id, $0.title) }, uniquingKeysWith: { first, _ in first })))
        }
    }

    func organizeProjectMove(_ targets: [Conversation], selection: ProjectOverride?) {
        guard canManageConversations, !targets.isEmpty else { return }
        let ids = Set(targets.map(\.id))
        device.manageConversationsAsync(source: L10n.text("整理会话"), ids: ids, operation: { [device] in
            try await device.moveConversationsToProject(targets, selection: selection)
            return ids
        }, completedIDs: { $0 }) { _ in }
    }
    func canRenameConversation(_ conversation: Conversation) -> Bool {
        conversation.canRename
    }
    func canDeleteConversation(_ conversation: Conversation) -> Bool {
        conversation.canDelete && !isRunning(conversation)
    }
    /// Submission dismisses the editor. Only an applied receipt publishes the new title.
    func renameConversation(_ conversation: Conversation, title: String, onSubmitted: () -> Void = {}) {
        guard canManageConversations else { presentOperationNotice(L10n.text("请等待正在进行的操作结束，再修改会话")); return }
        guard canRenameConversation(conversation) else { presentOperationNotice(L10n.text("此会话的原生标题当前无法修改")); return }
        let name = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { presentOperationNotice(L10n.text("会话名称不能为空")); return }
        if isPreview {
            device.renameInPreview(conversation.id, title: name)
            if snapshot?.conversation.id == conversation.id { snapshot?.conversation.title = name }
            onSubmitted(); return
        }
        guard let transport else { recordProblem(L10n.text("本地核心未配置")); return }
        device.manageConversations(source: L10n.text("重命名“{value}”", conversation.title), ids: [conversation.id], operation: {
            try transport.renameConversation(runtimeID: conversation.runtimeID, conversationID: conversation.id, title: name)
        }, completedIDs: { $0.applied ? [conversation.id] : [] }) { [weak device] receipt in
            if let snapshot = receipt.listing.managementSnapshot { device?.applyList(snapshot) }
            if receipt.applied { device?.noteRenamed(conversation.id, title: name) }
            device?.appendProblems(receipt.managementProblems)
        }
        onSubmitted()
    }
    private struct DeletionReceipt: Sendable {
        let listing: ConfigurationSnapshot?
        let deleted: Set<String>
        let failures: [AppProblem]
        let listRead: Result<ConfigurationSnapshot, Error>?
        let listWork: ProblemWork?
        let refreshed: SnapshotResult?
        let lostContext: Bool
    }

    func deleteConversation(_ conversation: Conversation) { deleteConversations([conversation]) }
    func deleteConversations(_ targets: [Conversation]) {
        guard canManageConversations else { presentOperationNotice(L10n.text("请等待正在进行的操作结束，再修改会话")); return }
        guard !targets.isEmpty, targets.allSatisfy(canDeleteConversation) else { presentOperationNotice(L10n.text("所选会话中有原生会话当前无法删除")); return }
        if isPreview {
            let ids = Set(targets.map(\.id))
            presentSelection(selectedConversationIDs.subtracting(ids))
            device.deleteInPreview(ids)
            if let loadedConversationID, ids.contains(loadedConversationID) { resetProjection() }
            return
        }
        guard let transport else { recordProblem(L10n.text("本地核心未配置")); return }
        let loadedID = loadedConversationID
        let contextID = snapshot?.conversation.runtimeID
        let scope = projectionScope()
        device.manageConversations(source: L10n.text("删除会话"), ids: Set(targets.map(\.id)), deleting: true, operation: {
            var latest: ConfigurationSnapshot?
            var deleted: Set<String> = []
            var failures: [AppProblem] = []
            var listRead: Result<ConfigurationSnapshot, Error>?
            var listWork: ProblemWork?
            var refreshed: SnapshotResult?
            var lostContext = false
            for target in targets {
                do {
                    let receipt = try transport.deleteConversation(runtimeID: target.runtimeID, conversationID: target.id)
                    if let snapshot = receipt.listing.managementSnapshot { latest = snapshot }
                    if receipt.complete { deleted.insert(target.id) }
                    failures += receipt.managementProblems(title: target.title)
                }
                catch { failures.append(AppProblem.failure(error, source: L10n.text("删除会话「{value}」", target.title))) }
            }
            if !failures.isEmpty {
                listWork = ProblemWork.begin(transport: transport)
                let read = Result { try transport.list() }
                listRead = read
                if case .success(let snapshot) = read { latest = snapshot }
                if let contextID, !deleted.contains(loadedID ?? "") {
                    do { refreshed = try transport.snapshot(runtimeID: contextID, conversationID: loadedID ?? "") }
                    catch { lostContext = true; failures.append(AppProblem.failure(error, source: L10n.text("读取当前会话"))) }
                }
            }
            return DeletionReceipt(listing: latest, deleted: deleted, failures: failures,
                                   listRead: listRead, listWork: listWork, refreshed: refreshed, lostContext: lostContext)
        }, completedIDs: { $0.deleted }) { [weak self, weak device] result in
            device?.noteDeleted(result.deleted)
            if let data = result.listing { device?.applyList(data) }
            device?.appendProblems(result.failures)
            if let read = result.listRead {
                ProblemWork.$current.withValue(result.listWork) {
                    switch read {
                    case .success(let snapshot):
                        device?.problemLog.reconcileListProblems(snapshot)
                        device?.clearActivityProblem("configuration-list")
                    case .failure(let error):
                        device?.recordProblem(error, source: L10n.text("刷新会话列表"), activityKey: "configuration-list")
                    }
                }
            }
            guard let self else { return }
            presentSelection(selectedConversationIDs.subtracting(result.deleted))
            if let loadedConversationID, result.deleted.contains(loadedConversationID) { resetProjection() }
            else if loadedConversationID == loadedID {
                if result.lostContext { requestProjectionResync() }
                else if let refreshed = result.refreshed { applySnapshotResult(refreshed, scope: scope) }
            }
        }
    }
}
