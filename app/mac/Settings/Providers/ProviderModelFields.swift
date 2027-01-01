import AppKit
import VeluneBindings

struct ProviderModelDraft: Identifiable {
    var id = UUID()
    var recordKey = ""
    var providerModelID = ""
    var nickname = ""
    var icon = ""
    var contextWindow = ""
    var maxOutputTokens = ""
    var declaresReasoning = false
    var reasoningLevels = ""
    var requestParameters = ""
    init() {}
    init(_ model: ProviderModel) {
        recordKey = model.recordKey; providerModelID = model.providerModelId; nickname = model.nickname; icon = model.icon ?? ""
        contextWindow = model.contextWindow.map { TokenCount.format($0) } ?? ""; maxOutputTokens = model.maxOutputTokens.map { TokenCount.format($0) } ?? ""
        declaresReasoning = model.reasoningLevels != nil; reasoningLevels = model.reasoningLevels?.joined(separator: ", ") ?? ""
        requestParameters = model.requestParameters?.map { "\($0.key)=\($0.value)" }.joined(separator: ", ") ?? ""
    }
    var displayName: String { nickname.isEmpty ? (providerModelID.isEmpty ? L10n.text("新模型") : providerModelID) : nickname }
    var validTokens: Bool { TokenCount.validLimits(context: contextWindow, output: maxOutputTokens) }
    /// Each pair reads `key=value`; a missing `=` or empty key is invalid.
    var parameters: [String: String]? {
        let pairs = requestParameters.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        guard !pairs.isEmpty else { return nil }
        var parsed: [String: String] = [:]
        for pair in pairs {
            guard let separator = pair.firstIndex(of: "=") else { return [:] }
            let key = pair[..<separator].trimmingCharacters(in: .whitespaces)
            if key.isEmpty { return [:] }
            parsed[key] = pair[pair.index(after: separator)...].trimmingCharacters(in: .whitespaces)
        }
        return parsed
    }
    var validParameters: Bool { requestParameters.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || parameters != [:] }
    var valid: Bool { !providerModelID.isEmpty && validTokens && validParameters }
    var efforts: [String]? { declaresReasoning ? reasoningLevels.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty } : nil }
    var capabilitySummary: String {
        guard validTokens else { return L10n.text("请检查 Token 上限") }
        let details = [
            TokenCount.parse(contextWindow).map { L10n.text("上下文 {value}", TokenCount.format($0)) },
            TokenCount.parse(maxOutputTokens).map { L10n.text("输出 {value}", TokenCount.format($0)) },
            efforts.map { $0.isEmpty ? L10n.text("无推理档位") : L10n.text("{value} 档推理强度", $0.count) },
        ].compactMap { $0 }
        return details.isEmpty ? L10n.text("未声明") : details.joined(separator: L10n.text("，"))
    }
    var parametersSummary: String { parameters.map { $0.isEmpty ? L10n.text("请检查格式") : $0.keys.sorted().joined(separator: L10n.text("、")) } ?? L10n.text("未设置") }
    var definition: ProviderModel { ProviderModel(recordKey: recordKey, providerModelId: providerModelID, nickname: nickname, icon: icon.isEmpty ? nil : icon, contextWindow: TokenCount.parse(contextWindow), maxOutputTokens: TokenCount.parse(maxOutputTokens), reasoningLevels: efforts, requestParameters: parameters) }
}

@discardableResult
@MainActor func appendProviderModelFields(to form: SettingsFormView, draft: ProviderModelDraft, showsParameters: Bool = true,
                                          read: @escaping () -> ProviderModelDraft, update: @escaping (ProviderModelDraft) -> Void) -> ToolField {
    weak var capabilitySection: DisclosureSectionView?
    weak var parameterSection: DisclosureSectionView?
    let tokenError = ToolUI.label(TokenCount.inputError, lines: 0)
    tokenError.textColor = .systemRed
    tokenError.isHidden = draft.validTokens
    let parameterError = ToolUI.label(L10n.text("每对参数写为 key=value。"), lines: 0)
    parameterError.textColor = .systemRed
    parameterError.isHidden = draft.validParameters

    func field(_ title: String, _ property: WritableKeyPath<ProviderModelDraft, String>, prompt: String = "") -> ToolField {
        ProviderSettingsLayout.field(title, draft[keyPath: property], prompt: prompt) { text in
            var value = read()
            value[keyPath: property] = text
            tokenError.isHidden = value.validTokens
            parameterError.isHidden = value.validParameters
            capabilitySection?.summary = value.capabilitySummary
            parameterSection?.summary = value.parametersSummary
            update(value)
        }
    }

    form.section(L10n.text("模型"))
    let modelID = field(L10n.text("模型 ID"), \.providerModelID, prompt: L10n.text("提供商 API 规定的标识"))
    form.row(L10n.text("模型 ID"), modelID)
    form.row(L10n.text("显示名称"), field(L10n.text("显示名称"), \.nickname, prompt: L10n.text("可选")))
    form.row(L10n.text("图标"), field(L10n.text("图标"), \.icon, prompt: L10n.text("SF Symbol 名称")))
    form.group()
    let capabilities = SettingsFormView()
    capabilities.row(L10n.text("上下文窗口"), field(L10n.text("上下文窗口"), \.contextWindow, prompt: L10n.text("如 272K")))
    capabilities.row(L10n.text("最大输出 Token"), field(L10n.text("最大输出 Token"), \.maxOutputTokens, prompt: L10n.text("如 32K")))
    capabilities.add(tokenError)
    let levels = SettingFieldRow(title: L10n.text("推理强度"), control: field(L10n.text("支持的推理强度"), \.reasoningLevels, prompt: L10n.text("逗号分隔，留空表示无可选档位")))
    levels.isHidden = !draft.declaresReasoning
    let declaresEffort = ToolToggle(L10n.text("声明支持的推理强度"), checked: draft.declaresReasoning) { enabled in
        var value = read()
        value.declaresReasoning = enabled
        levels.isHidden = !enabled
        capabilitySection?.summary = value.capabilitySummary
        update(value)
    }
    declaresEffort.toolTip = L10n.text("这里声明提供商支持的档位，不改变会话当前的推理强度。")
    declaresEffort.setAccessibilityHelp(declaresEffort.toolTip)
    capabilities.add(declaresEffort)
    capabilities.add(levels)
    capabilitySection = form.disclosure(L10n.text("能力与推理强度"), content: capabilities, expanded: !draft.validTokens, summary: draft.capabilitySummary)
    if showsParameters {
        form.group()
        let parameters = SettingsFormView()
        parameters.row(L10n.text("参数"), field(L10n.text("额外请求参数"), \.requestParameters, prompt: L10n.text("如 service_tier=priority")))
        parameters.add(parameterError)
        parameters.note(L10n.text("用逗号分隔 key=value。每次请求都会覆盖适配器的同名字段。"))
        parameterSection = form.disclosure(L10n.text("额外请求参数"), content: parameters, expanded: draft.parameters != nil, summary: draft.parametersSummary)
    }
    return modelID
}
