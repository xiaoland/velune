import VeluneBindings

extension Failure {
    var conversationManagementError: Error {
        TransportError.observation(self)
    }
}

extension ConversationListing {
    var managementSnapshot: ConfigurationSnapshot? {
        if case .refreshed(let snapshot) = self { return snapshot }
        return nil
    }
    var managementProblem: AppProblem? {
        guard case .failed(let failure) = self else { return nil }
        return .failure(failure.conversationManagementError, source: L10n.text("刷新会话列表"))
    }
}

extension OrganizationItemStatus {
    var completed: Bool {
        if case .applied = self { return true }
        return false
    }

    var managementError: Error? {
        switch self {
        case .applied: nil
        case .rejected(let failure), .unknown(let failure): failure.conversationManagementError
        case .partial(_, let pending): pending.conversationManagementError
        case .notAttempted: TransportError.rejected(L10n.text("此会话尚未处理"))
        }
    }
}

extension OrganizationReceipt {
    var completedConversationIDs: Set<String> {
        Set(items.compactMap { item in item.status.completed ? item.conversationId : nil })
    }
    func managementProblems(titles: [String: String] = [:]) -> [AppProblem] {
        var problems = items.compactMap { item in
            let title = titles[item.conversationId] ?? item.conversationId
            let source: String
            if case .partial = item.status {
                source = L10n.text("会话「{value}」的原生变更已生效，本地写入待完成", title)
            } else {
                source = L10n.text("整理会话「{value}」", title)
            }
            return item.status.managementError.map { AppProblem.failure($0, source: source).forConversation(item.conversationId) }
        }
        if let problem = listing.managementProblem { problems.append(problem) }
        return problems
    }
}

extension ConversationRenameReceipt {
    var applied: Bool {
        if case .applied = effect { return true }
        return false
    }
    var managementProblems: [AppProblem] {
        var problems: [AppProblem] = []
        switch effect {
        case .applied: break
        case .rejected(let failure), .unknown(let failure):
            problems.append(.failure(failure.conversationManagementError, source: L10n.text("重命名会话")))
        }
        if let problem = listing.managementProblem { problems.append(problem) }
        return problems
    }
}

extension ConversationDeletionReceipt {
    var complete: Bool {
        switch association {
        case .notApplicable:
            guard segments.count == 1, let segment = segments.first, case .deleted = segment.status else { return false }
            return true
        case .committed(let removed): return removed
        case .pending, .retained: return false
        }
    }
    func managementProblems(title: String) -> [AppProblem] {
        var problems = segments.compactMap { segment -> AppProblem? in
            let source = L10n.text("删除会话「{value}」", segments.count == 1 ? title : segment.conversationId)
            switch segment.status {
            case .deleted: return nil
            case .partial(let pending):
                return AppProblem.failure(pending.conversationManagementError, source: L10n.text("会话「{value}」的删除已获回执，目录待确认", segments.count == 1 ? title : segment.conversationId)).forConversation(segment.conversationId)
            case .rejected(let failure), .unknown(let failure): return AppProblem.failure(failure.conversationManagementError, source: source).forConversation(segment.conversationId)
            case .notAttempted: return AppProblem.failure(TransportError.rejected(L10n.text("此会话尚未处理")), source: source).forConversation(segment.conversationId)
            }
        }
        if case .pending(let failure) = association {
            problems.append(.failure(failure.conversationManagementError, source: L10n.text("保存会话关联")))
        }
        problems += cleanupFailures.map { .failure($0.conversationManagementError, source: L10n.text("清理已删除会话")) }
        if let problem = listing.managementProblem { problems.append(problem) }
        return problems
    }
}
