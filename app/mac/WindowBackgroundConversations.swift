import Combine
import Foundation

@MainActor
final class WindowBackgroundConversations {
    private final class Request {
        let tab: ConversationTab
        var watch: AnyCancellable?
        var timeout: Timer?
        init(_ tab: ConversationTab) { self.tab = tab }
    }

    private final class Resume {
        let request: Request
        let accepted: UInt64
        var submitted = false

        init(request: Request, accepted: UInt64) {
            self.request = request
            self.accepted = accepted
        }
    }

    private var sideChat: Request?
    private var resumes: [UUID: Resume] = [:]

    func cancelSideChat() {
        guard let request = sideChat else { return }
        sideChat = nil
        close(request)
    }

    func resolveSideChat(_ tab: ConversationTab, completion: @escaping (Result<SideChatTarget, TransportError>) -> Void) {
        let request = Request(tab)
        let id = tab.id
        sideChat = request
        watch(request, changed: { [weak self] in
            guard let self, let request = self.sideChat, request.tab.id == id, self.ready(request.tab.store) else { return }
            let target = request.tab.store.sideChatTarget
            self.cancelSideChat()
            if let target { completion(.success(target)) }
            else { completion(.failure(.rejected(L10n.text("此会话当前不能侧聊")))) }
        }, timedOut: { [weak self] in
            guard let self, self.sideChat?.tab.id == id else { return }
            self.cancelSideChat()
            completion(.failure(.rejected(L10n.text("打开侧聊超时"))))
        })
        tab.activate()
    }

    func resume(_ tab: ConversationTab, reportFailure: @escaping (String) -> Void) {
        tab.activate()
        let id = tab.id
        let request = Request(tab)
        resumes[id] = Resume(request: request, accepted: tab.store.acceptedSubmissions)
        watch(request, changed: { [weak self] in
            self?.advanceResume(id, reportFailure: reportFailure)
        }, timedOut: { [weak self] in
            guard let self, self.finishResume(id) else { return }
            reportFailure(L10n.text("继续会话超时"))
        })
    }

    private func advanceResume(_ id: UUID, reportFailure: (String) -> Void) {
        guard let resume = resumes[id] else { return }
        let store = resume.request.tab.store
        if resume.submitted {
            if store.acceptedSubmissions != resume.accepted || (!store.submissionInProgress) {
                finishResume(id)
            }
            return
        }
        guard ready(store) else { return }
        guard store.canResume else {
            finishResume(id)
            reportFailure(L10n.text("此会话当前不能继续"))
            return
        }
        resume.submitted = true
        store.continueTurn()
    }

    @discardableResult private func finishResume(_ id: UUID) -> Bool {
        guard let resume = resumes.removeValue(forKey: id) else { return false }
        close(resume.request)
        return true
    }

    private func ready(_ store: ConversationStore) -> Bool {
        store.loadedConversationID != nil && !store.historyReadPending && store.nextTurnSettled
    }

    private func watch(_ request: Request, changed: @escaping () -> Void, timedOut: @escaping @MainActor () -> Void) {
        request.watch = request.tab.store.objectWillChange.receive(on: RunLoop.main).sink { _ in changed() }
        request.timeout = Timer.scheduledTimer(withTimeInterval: 30, repeats: false) { _ in
            Task { @MainActor in timedOut() }
        }
    }

    private func close(_ request: Request) {
        request.watch = nil
        request.timeout?.invalidate()
        request.timeout = nil
        request.tab.close()
    }

#if VELUNE_DEV_CHECKS
    var hasResumeForCheck: Bool { !resumes.isEmpty }
#endif
}
