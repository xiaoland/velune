import Combine
import Foundation
#if canImport(VeluneBindings)
import VeluneBindings
#endif

extension RuntimeModelCatalog {
    var caption: String? {
        if attempt != nil { return L10n.text("正在读取代理的模型…") }
        if let failure {
            let detail = L10n.diagnostic(failure.cause.message)
            if let lastGood {
                let time = Date(timeIntervalSince1970: Double(lastGood.observedAtMs) / 1000).formatted(date: .abbreviated, time: .shortened)
                return L10n.text("{0}：{1}", L10n.text("上次更新于 {0}，刷新失败", time), detail)
            }
            return L10n.text("无法读取代理的模型：{value}", detail)
        }
        guard let lastGood else { return L10n.text("尚未读取模型目录") }
        if !lastGood.fresh { return L10n.text("显示上次读取的模型") }
        return lastGood.models.isEmpty ? L10n.text("代理未提供可选模型。") : nil
    }
}

@MainActor
final class ComposerModelCatalog: ObservableObject {
    private weak var conversation: ConversationModel?
    struct Target: Equatable, Sendable {
        let runtime: String
        let conversation: String?
        let project: String?
        var modelID: String? = nil
    }
    private var loaded: Target?
    private var requestID = UUID()
    let hostChanges = PassthroughSubject<Void, Never>()
    @Published private(set) var observation: RuntimeModelCatalog?
    @Published private(set) var transportFailure: String?
    var models: [RuntimeModel] { observation?.lastGood?.models ?? [] }
    var loading: Bool { transportFailure == nil && observation?.attempt != nil }
    var catalogFailure: String? { transportFailure ?? observation?.failure.map { L10n.diagnostic($0.cause.message) } }
    var staleNote: String? { transportFailure ?? observation?.caption ?? L10n.text("尚未读取模型目录") }
    var runtimeAvailable: Bool { loaded != nil && loaded == conversation?.composer.catalogTarget && observation?.lastGood != nil }

    init(conversation: ConversationModel) { self.conversation = conversation }
    func models(for runtime: String) -> [RuntimeModel]? {
        runtimeAvailable && loaded?.runtime == runtime ? observation?.lastGood?.models : nil
    }
    func observation(for target: Target) -> RuntimeModelCatalog? {
        guard loaded == target else { return nil }
        return transportFailure == nil ? observation : retainRuntimeModelObservation(observation: observation)
    }
    func clearModels() {
        requestID = UUID()
        loaded = nil
        observation = nil
        transportFailure = nil
    }

    func loadForCurrentRuntime(mode: RuntimeModelReadMode = .automatic, read: (() async throws -> RuntimeModelCatalog)? = nil) async {
        guard let conversation, conversation.peer != "preview", !Task.isCancelled else { return }
        let target = conversation.composer.catalogTarget
        guard !target.runtime.isEmpty else { return }
        if loaded != target { clearModels() }
        loaded = target
        let request = UUID()
        requestID = request
        do {
            let result: RuntimeModelCatalog
            if let read { result = try await read() } else {
                result = try await conversation.client.application(conversation.peer, operation: .configurationRead) {
                    try $0.runtimeModelObservation(runtimeId: target.runtime, conversationId: target.conversation, project: target.project, modelId: target.modelID, mode: mode)
                }
            }
            guard requestID == request, conversation.composer.catalogTarget == target, !Task.isCancelled else { return }
            observation = result
            transportFailure = nil
        } catch {
            guard requestID == request, conversation.composer.catalogTarget == target, !Task.isCancelled else { return }
            transportFailure = conversationFailure(error)
        }
    }
}

#if DEBUG
extension ComposerModelCatalog {
    func installPreview(_ models: [RuntimeModel], for target: Target, loading: Bool = false) {
        loaded = target
        observation = .init(attempt: loading ? 1 : nil, lastGood: .init(models: models, observedAtMs: 0, fresh: !loading))
    }
}
#endif
