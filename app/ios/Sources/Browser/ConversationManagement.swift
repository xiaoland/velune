import Foundation

/// Batch operations can overlap on a subset of the same conversations.
/// A row is busy until the last request covering it has finished.
struct ConversationWrites {
    struct Failure {
        let detail: String
        let retry: () -> Void
    }

    private var counts: [String: Int] = [:]
    private var failures: [String: Failure] = [:]

    var ids: Dictionary<String, Int>.Keys { counts.keys }

    mutating func begin(_ ids: Set<String>) {
        for id in ids {
            counts[id, default: 0] += 1
            failures[id] = nil
        }
    }

    mutating func finish(_ ids: Set<String>) {
        for id in ids {
            if counts[id] == 1 { counts[id] = nil }
            else { counts[id]? -= 1 }
        }
    }

    mutating func fail(_ ids: Set<String>, detail: String, retry: @escaping () -> Void) {
        for id in ids { failures[id] = Failure(detail: detail, retry: retry) }
    }

    func failure(_ id: String) -> Failure? { failures[id] }
}

struct ManagementProblemFact: Sendable {
    let key: String
    let failure: Failure?
}

struct ConversationManagementFeedback: Sendable {
    let listing: ConversationListing
    let issues: [String]
    let complete: Bool
    var facts: [ManagementProblemFact] = []
    var independentFailures: [Failure] = []
}

extension ConversationBrowserModel {
    func applyOrder(_ operation: ProjectLibraryOperation, moving row: ListedConversation) {
        manage([row], source: "调整会话顺序", problemKey: "order") { app in
            _ = try app.manageProjectLibrary(operation: operation)
            // Read through the normal refresh path. A failed read after a
            // successful write must not offer to replay the move.
            return ConversationManagementFeedback(listing: .notAttempted, issues: [], complete: true)
        } done: { [weak self] in self?.requestRefresh() }
    }

    func organize(_ rows: [ListedConversation], _ change: ConversationOrganizationChange, onDone: (() -> Void)? = nil) {
        let references = rows.map { $0.conversation.organizationReference(markingRead: change == .markRead) }
        let (source, key): (String, String) = switch change {
        case .pin: ("置顶", "pin")
        case .unpin: ("取消置顶", "unpin")
        case .archive: ("归档", "archive")
        case .unarchive: ("取消归档", "unarchive")
        case .markRead: ("标为已读", "mark-read")
        case .markUnread: ("标为未读", "mark-unread")
        case .moveToProject: ("移到项目", "move-project")
        case .noteDisplayed: ("显示确认", "note-displayed")
        }
        manage(rows, source: source, problemKey: key) {
            let receipt = try $0.organizeConversations(conversations: references, change: change)
            let titles = Dictionary(rows.map { ($0.conversation.id, $0.conversation.title.localizedText) }, uniquingKeysWith: { first, _ in first })
            return ConversationManagementFeedback(listing: receipt.listing, issues: receipt.items.compactMap { item in
                item.status.managementDetail.map { L10n.text("{0}：{1}", titles[item.conversationId] ?? item.conversationId, $0) }
            }, complete: receipt.items.allSatisfy { $0.status.managementDetail == nil },
               facts: receipt.items.compactMap { item in
                   let key = "item:\(item.runtimeId.utf8.count):\(item.runtimeId):\(item.conversationId)"
                   switch item.status {
                   case .applied: return ManagementProblemFact(key: key, failure: nil)
                   case .notAttempted: return nil
                   case .partial(_, let failure), .rejected(let failure), .unknown(let failure):
                       return ManagementProblemFact(key: key, failure: failure)
                   }
               })
        } done: { onDone?() }
    }

    func rename(_ row: ListedConversation, title: String) {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        manage([row], source: "重命名会话", problemKey: "rename") {
            let receipt = try $0.renameConversation(runtimeId: row.conversation.runtimeId, conversationId: row.conversation.id, title: trimmed)
            switch receipt.effect {
            case .applied: return ConversationManagementFeedback(listing: receipt.listing, issues: [], complete: true, facts: [.init(key: "rename", failure: nil)])
            case .rejected(let failure), .unknown(let failure):
                return ConversationManagementFeedback(listing: receipt.listing, issues: [failure.managementDetail], complete: false, facts: [.init(key: "rename", failure: failure)])
            }
        }
    }

    func delete(_ rows: [ListedConversation]) {
        for row in rows {
            manage([row], source: "删除会话", problemKey: "delete") {
                let receipt = try $0.deleteConversation(runtimeId: row.conversation.runtimeId, conversationId: row.conversation.id)
                var facts: [ManagementProblemFact] = []
                var issues = receipt.segments.compactMap { segment -> String? in
                    let detail: String
                    let key = "segment:\(segment.runtimeId.utf8.count):\(segment.runtimeId):\(segment.conversationId)"
                    switch segment.status {
                    case .deleted: facts.append(.init(key: key, failure: nil)); return nil
                    case .partial(let pending): facts.append(.init(key: key, failure: pending)); detail = L10n.text("{0}：{1}", L10n.text("删除已获回执，目录待确认"), pending.managementDetail)
                    case .rejected(let failure), .unknown(let failure): facts.append(.init(key: key, failure: failure)); detail = failure.managementDetail
                    case .notAttempted: detail = L10n.text("此会话尚未处理")
                    }
                    return L10n.text("{0}：{1}", segment.conversationId, detail)
                }
                let complete: Bool
                switch receipt.association {
                case .notApplicable: complete = receipt.segments.count == 1 && issues.isEmpty
                case .committed(let removed):
                    complete = removed
                    facts.append(.init(key: "association", failure: nil))
                case .retained: complete = false
                case .pending(let failure):
                    complete = false
                    facts.append(.init(key: "association", failure: failure))
                    issues.append(L10n.text("{0}：{1}", L10n.text("保存会话关联"), failure.managementDetail))
                }
                issues += receipt.cleanupFailures.map { L10n.text("{0}：{1}", L10n.text("清理已删除会话"), $0.managementDetail) }
                return ConversationManagementFeedback(listing: receipt.listing, issues: issues, complete: complete, facts: facts, independentFailures: receipt.cleanupFailures)
            }
        }
    }

    func stop(_ row: ListedConversation, observed: ConversationActivityFact) {
        guard isAvailable(), let target = observed.stopTarget,
              let current = stoppableActivity(row.conversation.id),
              current.stopTarget == target, current.contextRuntimeId == observed.contextRuntimeId else { return }
        let ids: Set<String> = [row.conversation.id]
        guard !writes.ids.contains(row.conversation.id) else { return }
        beginWrites(ids)
        let retry = { [weak self] in
            guard let self else { return }
            self.stop(row, observed: observed)
        }
        Task {
            let work = await ProblemStore.shared.begin()
            var writeFailure: String?
            defer {
                finishWrites(ids)
                if let writeFailure { failWrites(ids, detail: writeFailure, retry: retry) }
            }
            do {
                _ = try await client.application(peer, operation: .cancel) {
                    try $0.cancelObservedTurn(runtimeId: observed.contextRuntimeId, conversationId: observed.conversationId, turnId: target)
                }
                let origin = AppProblem.Origin.conversation(ConversationTarget(row, peer: peer))
                ProblemStore.shared.recover(key: "stop:" + target, origin: origin, work: work)
                await refresh()
            } catch {
                writeFailure = mobileError(error)
                report(error, "停止会话", conversation: row.conversation, work: work, key: "stop:" + target)
            }
        }
    }
}

extension Failure {
    var managementDetail: String { "\(L10n.diagnostic(message)) [\(phase): \(code)]" }
}

extension OrganizationItemStatus {
    var managementDetail: String? {
        switch self {
        case .applied: nil
        case .partial(_, let pending): L10n.text("{0}：{1}", L10n.text("原生变更已生效，本地写入待完成"), pending.managementDetail)
        case .rejected(let failure), .unknown(let failure): failure.managementDetail
        case .notAttempted: L10n.text("此会话尚未处理")
        }
    }
}
