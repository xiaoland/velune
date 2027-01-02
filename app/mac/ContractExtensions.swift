import Foundation
import VeluneBindings

func defaultRuntimeAvailability(_ instances: [RuntimeInstance]) -> [String: RuntimeExecutionAvailability] {
    Dictionary(uniqueKeysWithValues: instances.map {
        ($0.id, RuntimeExecutionAvailability(environmentEnabled: true, executionEnabled: $0.enabled))
    })
}


extension FollowUp {
    init() {
        self.init(queue: [], paused: nil, waiting: nil, canStopSubAgents: false, canQueue: false, canSteer: false,
                  canResume: false, canCompact: false, isCompacting: false, editable: [], canFork: false)
    }
    var waitingForSubAgents: Bool { waiting == .subAgents }
}

extension QueuedMessage: Identifiable {}

extension QueuePause {
    var explanation: String {
        switch self {
        case .turnStopped: L10n.text("上一轮已停止")
        case .turnFailed: L10n.text("上一轮失败")
        case .sendFailed: L10n.text("第一条未能发出")
        case .deliveryUnknown: L10n.text("第一条发送结果未知，请先核对会话")
        }
    }
}

extension TranscriptTurn: Identifiable {}
extension TranscriptOutlineEntry: Identifiable {}

extension RuntimeModel: Identifiable {
    public var id: ModelSelection { selection }
}

extension AcpConfigOption: Identifiable {}

extension AcpConfigChoice {
    var groupLabel: String? { groupName ?? group }
}

extension ProviderModel: Identifiable {
    public var id: String { recordKey }
    var displayName: String { nickname.isEmpty ? providerModelId : nickname }
}

extension ModelTemplate: Identifiable {
    var model: ProviderModel {
        ProviderModel(recordKey: "", providerModelId: suggestedProviderModelId, nickname: nickname, icon: icon, contextWindow: contextWindow,
                      maxOutputTokens: maxOutputTokens, reasoningLevels: reasoningLevels, requestParameters: nil)
    }
}

extension ApiProtocol: CaseIterable, Identifiable {
    public static var allCases: [ApiProtocol] { [.chatCompletions, .responses, .messages, .gemini] }
    public var id: Self { self }
}

extension ModelRoute: Identifiable {
    public var id: String { recordKey }
}

extension RoutingStrategy: CaseIterable, Identifiable {
    public static var allCases: [RoutingStrategy] { [.smart, .order, .rotate, .weight] }
    public var id: Self { self }
    var label: String {
        switch self { case .smart: L10n.text("智能"); case .order: L10n.text("顺序"); case .rotate: L10n.text("轮询"); case .weight: L10n.text("权重") }
    }
    var explanation: String {
        switch self {
        case .smart: L10n.text("优先使用重置前更可能用不完的额度：比较各提供商最紧的额度窗口还剩的比例与均匀消耗时此刻应剩的比例，临近重置仍有余量的先用；未报告重置周期的窗口只比较剩余比例。额度未知的排在后面，相同时按列表顺序。")
        case .order: L10n.text("按列表顺序使用，前面的模型不可用时才用后面的。")
        case .rotate: L10n.text("在模型之间轮流分配。")
        case .weight: L10n.text("按权重比例分配，权重越大分到越多。")
        }
    }
}

extension RuntimeInstance: Identifiable {}
extension RuntimeTypeDescriptor: Identifiable {}
extension PermissionMode: Identifiable {
    var localizedLabel: String { L10n.text(label) }
    var localizedDetail: String { L10n.text(detail) }
}
extension ProtocolDescriptor: Identifiable {}
extension SettingOption: Identifiable {}
extension SettingAction: Identifiable {}
extension SettingField: Identifiable {
    public var id: String { key }
}
extension RuntimeInteraction: Identifiable {}
extension InteractionOption: Identifiable {}
extension InteractionQuestion: Identifiable {}

extension ImportProviderCandidate: Identifiable {}
extension ImportModelCandidate: Identifiable {
    public var id: String { candidateKey }
}

extension SubAgent: Identifiable {
    public var id: String { conversationId }
}

extension Collaborator: Identifiable {
    public var id: String { conversationId }
}

enum HarnessLocation: Equatable, Sendable {
    case local
    case remote(String)
    case unknown

    var host: String? {
        switch self {
        case .local: nil
        case .remote(let name): name
        case .unknown: L10n.text("未确定的运行环境")
        }
    }
}

extension AgentHarnessSummary {
    var instance: RuntimeInstance {
        RuntimeInstance(enabled: enabled, id: id, name: name, typeId: typeId, gatewayId: gatewayId, settings: settings)
    }
}

extension DeliveredMessage: Identifiable {
    var text: String { blocks.compactMap(\.visibleText).joined() }
    var copiedText: String { blocks.compactMap(\.visibleText).joined(separator: "\n\n") }
    var hasDeferredPayload: Bool {
        blocks.contains { block in
            switch block {
            case .reasoning(_, .deferred), .tool(_, _, _, .deferred?, _), .image(_, .data(.deferred)): return true
            case .text, .notice, .runtimeFailure, .contextCompaction, .reasoning(_, .inline), .tool, .image, .file, .agentSender: return false
            }
        }
    }
    var hasDeferredImage: Bool { blocks.contains { if case .image(_, .data(.deferred)) = $0 { return true }; return false } }
}

extension DeliveredBlock {
    // Runtime defaults share this field with native tool names and command lines.
    static func toolTitle(_ title: String) -> String {
        switch title {
        case "命令执行", "文件修改", "任务通知", "工具操作", "工具调用", "工具结果", "工具": L10n.text(title)
        default: title
        }
    }

    var visibleText: String? {
        switch self {
        case .text(let text), .notice(let text), .contextCompaction(let text): text
        case .runtimeFailure(_, let detail, _): detail
        case .reasoning, .tool, .image, .file, .agentSender: nil
        }
    }
}

extension DeliveredMessage {
    init(id: String, role: MessageRole, timestampUnixMs: Int64? = nil, blocks: [DeliveredBlock]) {
        self.init(stamp: 0, completed: true, id: id, role: role, timestampUnixMs: timestampUnixMs, blocks: blocks)
    }
}

extension ProviderSummary: Identifiable {
    var composition: ProviderComposition {
        ProviderComposition(executionBackend: executionBackend, requestProfile: requestProfile, authenticationSource: authenticationSource, quotaSource: quotaSource)
    }
    init(previewOf draft: ProviderDraft) {
        self.init(id: draft.id, name: draft.name, protocol: draft.protocol, endpoint: draft.endpoint, executionBackend: draft.executionBackend,
                  requestProfile: draft.requestProfile, authenticationSource: draft.authenticationSource, quotaSource: draft.quotaSource,
                  authentication: .unconfigured, quotaAuthentication: QuotaAuthenticationDescription(configured: false, bindingConfirmed: false),
                  budget: draft.budget, quotaLimits: draft.quotaLimits, models: draft.models, codexClientVersion: draft.codexClientVersion, enabled: draft.enabled)
    }

    var configurationDraft: ProviderDraft {
        ProviderDraft(id: id, name: name, protocol: `protocol`, endpoint: endpoint, executionBackend: executionBackend,
                      requestProfile: requestProfile, authenticationSource: authenticationSource, quotaSource: quotaSource,
                      models: models, budget: budget, quotaLimits: quotaLimits, codexClientVersion: codexClientVersion, enabled: enabled)
    }
}

extension ProviderTemplate: Identifiable {
    var composition: ProviderComposition {
        ProviderComposition(executionBackend: executionBackend, requestProfile: requestProfile, authenticationSource: authenticationSource, quotaSource: quotaSource)
    }
}

extension GatewaySummary: Identifiable {}

extension ProviderAuthenticationDescription {
    static let unconfigured = ProviderAuthenticationDescription(method: .unconfigured, configured: false, accountLabel: nil, provenance: nil, actions: [], disclosure: nil, linkedLogin: nil)
    var loginAction: SettingAction? { actions.first { $0.id == "login" } }
    var awaitsSignIn: Bool { method == .oAuth && !configured }
}

extension AuthenticationMethod {
    var label: String {
        switch self { case .apiKey: "API key"; case .oAuth: "OAuth"; case .unconfigured: L10n.text("尚未配置") }
    }
}

private extension Int64 {
    var unixMsDate: Date { Date(timeIntervalSince1970: Double(self) / 1000) }
}

extension QuotaObservation {
    var observedAt: Date? { (windows.compactMap(\.observedAt) + balances.map(\.observedAt)).max() }
}

extension QuotaWindowObservation {
    var resetsAt: Date? { resetAtMs?.unixMsDate }
    var observedAt: Date? { observedAtMs?.unixMsDate }
    func applies(to providerModelID: String) -> Bool { modelIds?.contains(providerModelID) ?? true }
    var appliesToAnyModel: Bool { modelIds?.isEmpty != true }
    var hasModelMapping: Bool { modelIds?.isEmpty == false }
}

extension QuotaBalanceObservation {
    var observedAt: Date { observedAtMs.unixMsDate }
    var formatted: String { amount.formatted(.currency(code: unit).presentation(.narrow)) }
}

extension RuntimeRetry {
    var label: String {
        switch self {
        case .native: L10n.text("代理正在重试")
        case .waiting(let attempt, let maximum, let at): L10n.text("第 {0}/{1} 次重试将于 {2} 开始", attempt, maximum, Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .omitted, time: .standard))
        case .attempted(let attempt, let maximum): L10n.text("已发起第 {0}/{1} 次重试", attempt, maximum)
        case .exhausted(let attempts): L10n.text("重试 {value} 次后仍未恢复", attempts)
        case .cancelled: L10n.text("已停止重试")
        case .recovered: L10n.text("已恢复")
        }
    }
}

extension RuntimeFailureKind {
    var title: String {
        switch self {
        case .serverOverloaded: L10n.text("服务器繁忙")
        case .rateLimited: L10n.text("请求受频率限制")
        case .unauthorized: L10n.text("登录已失效")
        case .quotaExceeded: L10n.text("额度已用尽")
        case .modelUnavailable: L10n.text("所选模型不可用")
        case .inputTooLarge: L10n.text("输入超出上下文上限")
        case .other: L10n.text("代理执行失败")
        }
    }
}

extension InputAccess {
    var composerTitle: String {
        switch self {
        case .editable, .externalQueue: L10n.text("可输入")
        case .checkingControl: L10n.text("正在检查")
        case .externalController: L10n.text("会话已锁定")
        case .controlUnavailable: L10n.text("暂不可发送")
        case .externalExecution: L10n.text("外部执行中")
        case .readOnly: L10n.text("只读会话")
        }
    }
    var composerPlaceholder: String {
        switch self {
        case .editable, .externalQueue: L10n.text("输入消息")
        case .checkingControl: L10n.text("正在检查会话控制权…")
        case .externalController: L10n.text("可继续编辑草稿，控制权释放后可发送")
        case .controlUnavailable: L10n.text("可继续编辑草稿，确认会话控制权后可发送")
        case .externalExecution: L10n.text("等待外部执行结束后继续")
        case .readOnly: L10n.text("可编辑草稿，暂不能发送")
        }
    }
    var message: String? {
        switch self {
        case .editable, .externalQueue: nil
        case .checkingControl: L10n.text("正在检查会话控制权…")
        case .externalController: L10n.text("另一个客户端正在控制此会话。草稿可继续编辑，控制权释放后可发送。")
        case .controlUnavailable: L10n.text("暂时无法确认会话控制权，正在重试。请检查代理连接。")
        case .externalExecution: L10n.text("此会话正在其他客户端执行，请等待执行结束。")
        case .readOnly: L10n.text("此会话当前不能提交消息。草稿可继续编辑。")
        }
    }
}
