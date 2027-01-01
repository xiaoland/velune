import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    enum Operation: String {
        case statusLine = "保存状态栏设置"
        case outline = "保存大纲设置"
        case linkedOpening = "保存关联会话打开方式"
        case usageDisplay = "保存用量显示设置"
        case contextUsage = "保存上下文用量显示设置"
        case saveProvider = "保存提供商"
        case clearQuotas = "清除额度历史"
        case readAPIKey = "读取提供商 API key"
        case saveTemplate = "保存模型模板"
        case publicModels = "读取公共模型目录"
        case subscriptionModels = "读取订阅模型"
        case deleteTemplate = "删除模型模板"
        case previewImport = "预览导入提供商"
        case applyImport = "导入提供商"
        case saveRoute = "保存模型路由"
        case deleteRoute = "删除模型路由"
        case deleteProvider = "删除提供商"
        case refreshGateway = "刷新网关"
        case startLogin = "开始提供商登录"
        case answerLogin = "提交登录答复"
        case cancelLogin = "取消提供商登录"
        case inspectLogin = "检查提供商登录"
        case logout = "退出提供商登录"
        case runtimeLogin = "开始代理登录"
        case runtimeLogout = "退出代理登录"
        case importHarnesses = "导入代理"
        case saveRuntime = "保存代理"
        case autoCompaction = "保存自动压缩设置"
        case deleteRuntime = "删除代理"
        case catalog = "更新运行环境与代理"
        case probeRuntime = "检查运行环境"
    }
    func isPerforming(_ operation: Operation) -> Bool { pendingOperations[operation] != nil }
    var isUpdatingAgents: Bool {
        isShuttingDown || [.catalog, .saveRuntime, .deleteRuntime, .importHarnesses].contains(where: isPerforming)
    }
    var isUpdatingProviders: Bool {
        isShuttingDown || [.saveProvider, .deleteProvider, .applyImport, .refreshGateway].contains(where: isPerforming)
    }
    var isUpdatingRoutes: Bool {
        isShuttingDown || [.saveRoute, .deleteRoute].contains(where: isPerforming)
    }
    var isUpdatingTemplates: Bool {
        isShuttingDown || [.saveTemplate, .deleteTemplate, .publicModels].contains(where: isPerforming)
    }
    var isUpdatingProviderImport: Bool {
        isShuttingDown || [.previewImport, .applyImport].contains(where: isPerforming)
    }
    var isSubmittingProviderLogin: Bool {
        isShuttingDown || [.startLogin, .answerLogin, .cancelLogin, .inspectLogin, .logout].contains(where: isPerforming)
    }
    #if VELUNE_DEV_CHECKS
    var isLoading: Bool { !pendingOperations.isEmpty }
    var isBusy: Bool { isLoading || isShuttingDown || authenticationRunning }
    #endif

    func activeTransport() throws -> Transport {
        guard let transport, !isShuttingDown else { throw TransportError.unavailable }
        return transport
    }

    // A request always replies once, including a refusal before it reaches the queue.
    // Only tracked operations affect busy indicators. Clear them before delivering the result.
    func runRequest<T: Sendable>(_ operation: @escaping (Transport) throws -> T,
                                         tracking name: Operation? = nil,
                                         completion: @escaping (Result<T, Error>) -> Void) {
        guard !isShuttingDown else { return completion(.failure(TransportError.quitting)) }
        guard let transport else { return completion(.failure(TransportError.unavailable)) }
        if let name { beginOperation(name) }
        performOnQueue { [self] in
            let result = Result { try operation(transport) }
            DispatchQueue.main.async { [self] in
                if let name { endOperation(name) }
                completion(result)
            }
        }
    }

    enum FailureHandling { case present, recordOnly, caller }

    func request<T: Sendable>(_ name: Operation, failures: FailureHandling = .present,
                                      _ operation: @escaping (Transport) throws -> T,
                                      completion: @escaping (Result<T, Error>) -> Void) {
        runRequest(operation, tracking: name) { [self] result in
            if case .failure(let error) = result, failures != .caller {
                recordProblem(error, source: L10n.text(name.rawValue),
                              presentWindow: failures == .recordOnly || isShuttingDown ? false : nil)
            }
            completion(result)
        }
    }

    /// Use only when the caller has no state waiting for a reply.
    func enqueue<T: Sendable>(_ name: Operation, _ operation: @escaping (Transport) throws -> T,
                                      apply: @escaping (T) -> Void) {
        request(name, operation) { result in
            if case .success(let value) = result { apply(value) }
        }
    }
}
