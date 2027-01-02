import Combine
import Foundation
import VeluneBindings

/// Assembly rules and the open session's loaded view. The wording and the evaluation come from the core;
/// this only reads and writes them, the same commands the phones use.
@MainActor final class ResourceAssemblyModel: ObservableObject {
    @Published private(set) var rules: [AssemblyRule] = []
    @Published private(set) var loaded: [LoadedResource] = []
    @Published private(set) var modelObservations: [String: RuntimeModelCatalog] = [:]
    var models: [String: [RuntimeModel]] { modelObservations.compactMapValues(\.models) }
    @Published private(set) var isWorking = false
    @Published var failure: String?
    private let transport: Transport?
    private let queue = DispatchQueue(label: "local.velune.resource-assembly", qos: .userInitiated)
    private var generation = 0
    private var modelChanges: Task<Void, Never>?
    private var pendingModels = Set<String>()
    private var pendingModelModes: [String: RuntimeModelReadMode] = [:]
    private var previewGeneration = 0

    func preview(_ context: AssemblyContext, done: @escaping ([AssemblyDecision]) -> Void) {
        guard let transport else { return }
        previewGeneration += 1
        let request = previewGeneration
        queue.async { [weak self] in
            let result = Result { try transport.previewAssembly(context) }
            DispatchQueue.main.async {
                guard let self, request == self.previewGeneration else { return }
                switch result {
                case .success(let decisions): done(decisions)
                case .failure(let error): self.failure = ResourceFailure(error).message
                }
            }
        }
    }

    init(transport: Transport?, store: DeviceStore? = nil) {
        self.transport = transport
        if let store {
            let changes = store.dataChanges([.runtimeModels])
            modelChanges = Task { [weak self] in
                for await _ in changes {
                    guard let self else { return }
                    for id in Array(modelObservations.keys) { loadModels(runtimeID: id, mode: .observe) }
                }
            }
        }
    }
    deinit { modelChanges?.cancel() }

    func reload() {
        guard let transport else { return }
        generation += 1
        let current = generation
        queue.async { [weak self] in
            let result = Result { (try transport.assemblyRules(), try transport.loadedResources()) }
            DispatchQueue.main.async {
                guard let self, self.generation == current else { return }
                switch result {
                case .success(let (rules, loaded)):
                    self.rules = rules
                    self.loaded = loaded
                    self.failure = nil
                case .failure(let error): self.failure = L10n.text("无法读取装配规则：{value}", ResourceFailure(error).message)
                }
            }
        }
    }

    func save(_ rule: AssemblyRule, feedback: ReloadFeedback? = nil, done: @escaping () -> Void) {
        write({ try $0.saveAssemblyRule(rule) }, feedback: feedback, done: done)
    }

    func delete(_ id: String, done: @escaping () -> Void) {
        write({ try $0.deleteAssemblyRule(id) }, done: done)
    }

    /// Tapping a resource switches it for this session; a resource that is already set by hand goes back to the rules.
    func toggle(_ item: LoadedResource) {
        set(item, enabled: item.source == .manual ? nil : !item.intended)
    }

    func clearOverride(_ item: LoadedResource) { set(item, enabled: nil) }

    func set(_ item: LoadedResource, enabled: Bool?) {
        let id = item.templateId
        write({ try $0.setAssemblyOverride(templateID: id, enabled: enabled) }, done: {})
    }

    /// The same model catalog the composer offers, for one agent.
    func loadModels(runtimeID: String, mode: RuntimeModelReadMode = .automatic) {
        guard let transport, mode != .automatic || modelObservations[runtimeID] == nil else { return }
        guard pendingModels.insert(runtimeID).inserted else {
            if mode == .refresh || (mode == .observe && pendingModelModes[runtimeID] != .refresh) {
                pendingModelModes[runtimeID] = mode
            }
            return
        }
        if modelObservations[runtimeID] == nil { modelObservations[runtimeID] = .unread }
        queue.async { [weak self] in
            let result = Result { try transport.runtimeModelSnapshot(runtimeID: runtimeID, mode: mode) }
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                pendingModels.remove(runtimeID)
                switch result {
                case .success(let observation): modelObservations[runtimeID] = RuntimeModelCatalog(observation)
                case .failure(let error):
                    modelObservations[runtimeID] = RuntimeModelCatalog(modelObservations[runtimeID]?.observation, transportFailure: ResourceFailure(error).message)
                }
                if let pending = pendingModelModes.removeValue(forKey: runtimeID) {
                    loadModels(runtimeID: runtimeID, mode: pending)
                }
            }
        }
    }

    private func write(_ work: @escaping @Sendable (Transport) throws -> Void, feedback: ReloadFeedback? = nil, done: @escaping () -> Void) {
        guard !isWorking else { return }
        guard let transport else { failure = L10n.text("本地核心未配置"); return }
        feedback?.begin()
        isWorking = true
        failure = nil
        queue.async { [weak self] in
            let result = Result { try work(transport) }
            DispatchQueue.main.async {
                guard let self else { return }
                self.isWorking = false
                feedback?.finish(succeeded: (try? result.get()) != nil)
                switch result {
                case .success:
                    done()
                    self.reload()
                case .failure(let error):
                    self.failure = ResourceFailure(error).message
                }
            }
        }
    }
}

extension AssemblyEffect {
    var title: String { self == .enable ? L10n.text("启用") : L10n.text("停用") }
}

extension AssemblyCondition {
    func summary(kindName: (String) -> String) -> String {
        let parts = [
            runtimeId.map { L10n.text("代理：{value}", $0) } ?? agentKind.map { L10n.text("代理：{value}", kindName($0)) },
            model.map { L10n.text("模型：{value}", $0) },
            provider.map { L10n.text("提供商：{value}", $0) },
            project.map { L10n.text("项目：{value}", $0) },
            device.map { L10n.text("设备：{value}", $0) },
        ].compactMap { $0 }
        return parts.isEmpty ? L10n.text("所有会话") : parts.joined(separator: L10n.text("；"))
    }
}

extension LoadedResource {
    var stateText: String {
        switch mismatch {
        case .expectedButAbsent: return L10n.text("应加载，但代理没有加载")
        case .presentButDisabled: return L10n.text("应停用，但代理仍在加载")
        case .none:
            if let actual { return actual ? L10n.text("已加载") : L10n.text("未加载") }
            let intent = intended ? L10n.text("应加载") : L10n.text("应停用")
            return L10n.text("{0}，{1}", intent, L10n.text("代理未上报"))
        }
    }

    func sourceText(rules: [AssemblyRule]) -> String {
        switch source {
        case .rule(let id): L10n.text("来自规则「{value}」", rules.first { $0.id == id }?.name ?? id)
        case .manual: L10n.text("会话中手动设置")
        }
    }
}
