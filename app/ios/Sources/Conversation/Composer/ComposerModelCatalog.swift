import Combine
import Foundation
#if canImport(VeluneBindings)
import VeluneBindings
#endif

@MainActor
final class ComposerModelCatalog: ObservableObject {
    private weak var conversation: ConversationModel?
    struct Target: Equatable, Sendable {
        let runtime: String
        let conversation: String?
        let project: String?
    }
    private var loaded: Target?
    private var requestID = UUID()
    /// The failure this catalog put on the conversation; the composer shows it, the banner skips it.
    private(set) var catalogFailure: String?
    @Published var models: [RuntimeModel] = []
    @Published private(set) var reading = false
    /// The host shows a list it is still refreshing; its announcement replaces the list in place.
    @Published private(set) var refreshing = false
    /// The list is the last one read: the latest refresh failed. Secondary information, not an error.
    @Published private(set) var staleNote: String?
    private var refreshWatch: Task<Void, Never>?
    var loading: Bool { reading || refreshing }
    var runtimeAvailable: Bool { loaded != nil && loaded == conversation?.composer.catalogTarget }

    init(conversation: ConversationModel) { self.conversation = conversation }

    func models(for runtime: String) -> [RuntimeModel]? {
        runtimeAvailable && loaded?.runtime == runtime ? models : nil
    }

    func observation(for runtime: String) -> ComposerCatalog {
        loading || loaded?.runtime == runtime ? observation : .unrequested
    }

    var observation: ComposerCatalog {
        if loading { return .loading(retained: runtimeAvailable ? models : nil) }
        if catalogFailure != nil { return .failed(retained: nil) }
        if staleNote != nil { return .failed(retained: models) }
        return runtimeAvailable ? .ready(models: models) : .unrequested
    }

    func clearModels() {
        requestID = UUID()
        refreshWatch?.cancel()
        loaded = nil
        reading = false
        refreshing = false
        staleNote = nil
        models = []
        clearFailure()
    }

    func loadForCurrentRuntime(read: (() async throws -> RuntimeModelCatalog)? = nil) async {
        guard let conversation, conversation.peer != "preview", !Task.isCancelled else { return }
        let target = conversation.composer.catalogTarget
        guard !target.runtime.isEmpty else { return }
        if loaded != target { clearModels() }
        let request = UUID()
        requestID = request
        reading = true
        defer { if requestID == request { reading = false } }
        do {
            let result: RuntimeModelCatalog
            if let read { result = try await read() } else { result = try await snapshot(of: target, in: conversation) }
            guard requestID == request, conversation.composer.catalogTarget == target, !Task.isCancelled else { return }
            loaded = target
            show(result)
            clearFailure()
            if result.refreshing { follow(target) }
        } catch {
            guard requestID == request, conversation.composer.catalogTarget == target, !Task.isCancelled else { return }
            loaded = nil
            conversation.report(error, source: "读取模型")
            catalogFailure = conversation.failure
        }
    }

    private func snapshot(of target: Target, in conversation: ConversationModel) async throws -> RuntimeModelCatalog {
        try await conversation.client.application(conversation.peer, operation: .configurationRead) {
            try $0.runtimeModelsFor(runtimeId: target.runtime, conversationId: target.conversation, project: target.project)
        }
    }

    private func show(_ snapshot: RuntimeModelCatalog) {
        models = snapshot.models
        refreshing = snapshot.refreshing
        if !snapshot.refreshing, let failure = snapshot.refreshFailure {
            if let at = snapshot.observedAtMs {
                let time = Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .abbreviated, time: .shortened)
                staleNote = L10n.text("上次更新于 {0}，刷新失败", time)
            } else {
                staleNote = L10n.diagnostic(failure.message)
            }
        } else {
            staleNote = nil
        }
    }

    /// The host ends every background refresh with an announcement. The first answer only fixes
    /// where the host stands, and one that came before it would be missed, so each answer
    /// is followed by a read; the list is replaced where it is, until the host says it is done.
    private func follow(_ target: Target) {
        refreshWatch?.cancel()
        refreshWatch = Task { [weak self] in
            var cursor: UInt64 = 0
            while !Task.isCancelled {
                guard let self, let conversation = self.conversation, self.refreshing, self.loaded == target else { return }
                let watched = cursor
                let notice = try? await conversation.client.application(conversation.peer, operation: .configurationRead) {
                    try $0.awaitChangesWithData(list: nil, composer: nil, conversations: [],
                                                topics: [DataCursor(topic: .runtimeModels, cursor: watched)], waitMs: 2_500)
                }
                guard !Task.isCancelled else { return }
                guard let notice else {
                    // The device is out of reach: stop saying a refresh is under way.
                    self.refreshing = false
                    self.staleNote = L10n.text("无法连接设备")
                    return
                }
                guard let next = notice.topics.first(where: { $0.topic == .runtimeModels })?.cursor, next != cursor else { continue }
                cursor = next
                guard let fresh = try? await snapshot(of: target, in: conversation) else { continue }
                guard !Task.isCancelled, self.loaded == target, conversation.composer.catalogTarget == target, !self.reading else { return }
                show(fresh)
            }
        }
    }

    private func clearFailure() {
        if let catalogFailure, conversation?.failure == catalogFailure { conversation?.failure = nil }
        catalogFailure = nil
    }
}


#if DEBUG
extension ComposerModelCatalog {
    func installPreview(_ models: [RuntimeModel], for target: Target, loading: Bool = false) {
        loaded = target
        self.models = models
        self.reading = loading
    }
}
#endif
