import AppKit
import VeluneBindings

extension RuntimeKind {
    var usesACPClient: Bool { self == .acp || self == .devin }
}

/// The same setting is expressed in the quantity its runtime actually accepts.
enum RuntimeAutoCompactionInput {
    case codex, claude, pi, deepSeek

    init?(_ runtime: RuntimeKind) {
        switch runtime {
        case .codex166: self = .codex
        case .claudeCode: self = .claude
        case .pi: self = .pi
        case .deepSeek: self = .deepSeek
        case .acp, .devin, .cohub: return nil
        }
    }

    var label: String {
        switch self {
        case .codex: L10n.text("压缩触发阈值（Token）")
        case .claude: L10n.text("自动压缩窗口（Token）")
        case .pi: L10n.text("压缩预留量（Token）")
        case .deepSeek: L10n.text("压缩触发比例（%）")
        }
    }

    var guidance: String {
        switch self {
        case .codex: L10n.text("Codex 会按实际模型窗口限制生效阈值。")
        case .claude: L10n.text("接受 100K 到 1M Token。Claude Code 会为输出与摘要预留空间。")
        case .pi: L10n.text("上下文剩余空间小于预留量时触发。")
        case .deepSeek: L10n.text("输入 1 到 100 的整数，须高于模型的保留比例。DeepSeek 代理会为输出和压缩预留空间。")
        }
    }

    var formatError: String {
        self == .deepSeek ? L10n.text("请输入整数百分比。") : L10n.text("请输入正整数 Token 数，可用 K、M 或 B。")
    }

    static func text(_ setting: AutoCompactionSetting) -> String {
        switch setting {
        case .codex(let limit), .claude(let limit), .pi(let limit): TokenCount.format(limit)
        case .deepSeek(let percent): String(percent)
        case .acp(let optionID, let value):
            switch value {
            case .select(let selection): L10n.text("{0}：{1}", optionID, selection)
            case .boolean(let enabled): L10n.text("{0}：{1}", optionID, enabled ? L10n.text("开启") : L10n.text("关闭"))
            }
        }
    }

    func setting(_ text: String) -> AutoCompactionSetting? {
        let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if self == .deepSeek {
            let digits = value.hasSuffix("%") ? String(value.dropLast()).trimmingCharacters(in: .whitespaces) : value
            guard !digits.isEmpty, digits.utf8.allSatisfy({ (48...57).contains($0) }), let percent = UInt8(digits) else { return nil }
            return .deepSeek(thresholdPercent: percent)
        }
        guard let tokens = TokenCount.parse(value) else { return nil }
        switch self {
        case .codex: return .codex(tokenLimit: tokens)
        case .claude: return .claude(windowTokens: tokens)
        case .pi: return .pi(reserveTokens: tokens)
        case .deepSeek: return nil
        }
    }
}

/// A model is fixed for the life of the editor. The user only picks which
/// instance interprets its setting.
struct ModelAutoCompactionTarget: Hashable, Identifiable {
    enum Scope: Hashable {
        case managed(gatewayID: String)
        case native(runtimeID: String, type: RuntimeKind)
    }

    let model: ModelSelection
    let title: String
    let scope: Scope
    var id: Self { self }

    @MainActor static func managed(_ modelKey: String, title: String, in store: DeviceStore) -> Self? {
        guard !modelKey.isEmpty, store.gateway.providers.contains(where: { $0.models.contains { $0.recordKey == modelKey } })
            || store.gateway.routes.contains(where: { $0.recordKey == modelKey }) else { return nil }
        return Self(model: .managed(modelRecordKey: modelKey), title: title, scope: .managed(gatewayID: store.gateway.id))
    }

    /// The catalog can omit an old model, but the policy still carries its exact identity.
    static func native(_ model: ModelSelection, title: String?, runtime: RuntimeInstance) -> Self? {
        guard case .native(let provider, let modelID) = model, !modelID.isEmpty else { return nil }
        switch runtime.typeId {
        case .claudeCode, .devin, .acp: guard provider == nil else { return nil }
        case .pi, .deepSeek: guard let provider, !provider.isEmpty else { return nil }
        default: break
        }
        let name = title ?? provider.map { L10n.text("{0}（{1}）", modelID, $0) } ?? modelID
        return Self(model: model, title: name, scope: .native(runtimeID: runtime.id, type: runtime.typeId))
    }

    @MainActor func runtimes(in store: DeviceStore) -> [RuntimeInstance] {
        let matching: [RuntimeInstance]
        switch scope {
        case .managed(let gatewayID):
            guard gatewayID == store.gateway.id, case .managed(let key) = model,
                  Self.managed(key, title: title, in: store) != nil else { return [] }
            matching = store.runtimeInstances.filter { runtime in
                runtime.gatewayId == gatewayID && RuntimeAutoCompactionInput(runtime.typeId) != nil
                    && (supportsModel(runtime, in: store)
                        || (try? runtimeModelAutoCompactions(runtime: runtime).contains { $0.model == model }) == true)
            }
        case .native(let runtimeID, let type):
            matching = store.runtimeInstances.filter { $0.id == runtimeID && $0.typeId == type }
        }
        return matching.sorted {
            let order = $0.name.localizedStandardCompare($1.name)
            return order == .orderedSame ? $0.id < $1.id : order == .orderedAscending
        }
    }

    @MainActor func supportsModel(_ runtime: RuntimeInstance, in store: DeviceStore) -> Bool {
        guard case .managed(let key) = model else { return true }
        let memberKey = store.gateway.routes.first { $0.recordKey == key }?.members.first ?? key
        guard let protocolID = store.routeMember(memberKey)?.provider.protocol,
              let type = store.runtimeTypes.first(where: { $0.id == runtime.typeId }) else { return false }
        return type.supportedProviderProtocols.contains(protocolID)
    }
}

extension DeviceStore {
    var hasModelAutoCompactionWriter: Bool { transport != nil && !isShuttingDown }
}

/// The saved model is fixed. Editing a value locks the selected runtime
/// until it is saved or reverted.
@MainActor final class RuntimeAutoCompactionController: NSViewController {
    private let store: DeviceStore
    private let target: ModelAutoCompactionTarget
    private let close: () -> Void
    private var runtimeID: String?
    private var editedValue: String?
    private var saving = false
    private var saveError: String?
    private lazy var observation = ToolObservation { [weak self] in self?.updateControls() }
    private var picker: ToolPicker?
    private var valueField: ToolField?
    private var saveButton: ToolButton?
    private var undoButton: ToolButton?
    private var cancelButton: ToolButton?
    private var issue: NSTextField?

    init(store: DeviceStore, target: ModelAutoCompactionTarget, dismiss: @escaping () -> Void) {
        self.store = store
        self.target = target
        close = dismiss
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = NSSize(width: 450, height: 300)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = NSView()
        runtimeID = runtimes.first { instance in
            (try? runtimeModelAutoCompactions(runtime: instance).contains { $0.model == target.model }) == true
        }?.id ?? runtimes.first?.id
        observation.watch(store)
        render()
    }

    static func addAction(to form: SettingsFormView, store: DeviceStore, target: ModelAutoCompactionTarget?,
                          presenter: NSViewController) -> NSButton {
        let button = action(store: store, target: target, presenter: presenter)
        form.add(button)
        if target == nil, let reason = button.toolTip { form.note(reason) }
        return button
    }

    static func action(store: DeviceStore, target: ModelAutoCompactionTarget?, presenter: NSViewController) -> NSButton {
        let button = ToolButton(L10n.text("自动压缩…")) { [weak presenter] in
            guard let target, let presenter else { return }
            let window = presenter.view.window
            SettingsControls.sheet(in: window, size: NSSize(width: 450, height: 300)) { dismiss in
                RuntimeAutoCompactionController(store: store, target: target, dismiss: dismiss)
            }
        }
        button.setAccessibilityIdentifier("model-config-auto-compaction")
        let reason: String? = target == nil ? L10n.text("保存后可设置自动压缩。") : !store.hasModelAutoCompactionWriter ? L10n.text("当前设备不可写。") : (store.isShuttingDown || store.isPerforming(.autoCompaction)) ? L10n.text("正在读取配置。") : nil
        ProviderSettingsLayout.disabled(button, when: reason)
        return button
    }

    private var runtimes: [RuntimeInstance] { target.runtimes(in: store) }
    private var current: RuntimeInstance? { runtimes.first { $0.id == runtimeID } }
    private var original: Result<AutoCompactionSetting?, Error> {
        Result {
            guard let current else { return nil }
            return try runtimeModelAutoCompactions(runtime: current).first { $0.model == target.model }?.setting
        }
    }

    private var originalText: String { (try? original.get()).map(RuntimeAutoCompactionInput.text) ?? "" }
    private var clearingOnly: Bool { current.map { !target.supportsModel($0, in: store) } ?? false }
    private var disabledReason: String? {
        guard store.hasModelAutoCompactionWriter else { return L10n.text("当前设备不可写。") }
        guard !(store.isShuttingDown || store.isPerforming(.autoCompaction)), !saving else { return L10n.text("正在处理配置。") }
        if case .success(.some(.acp)) = original { return nil }
        guard let editedValue, current != nil, case .success = original else { return L10n.text("修改设置后可保存。") }
        return clearingOnly && !editedValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? L10n.text("此实例只可清除设置。") : nil
    }

    private func render() {
        let form = SettingsFormView(grouped: true)
        form.section(L10n.text("自动压缩"))
        form.row(L10n.text("模型"), ToolUI.label(target.title))
        let instances = runtimes
        picker = nil
        valueField = nil
        if instances.isEmpty {
            form.note(L10n.text("此模型没有可配置自动压缩的代理。"))
        } else if case .managed = target.scope {
            let names = instances.map { $0.enabled ? $0.name : L10n.text("{value}（已停用）", $0.name) }
            let selection = instances.firstIndex { $0.id == runtimeID } ?? -1
            let control = ToolPicker(names, selected: selection) { [weak self] index in
                guard let self, editedValue == nil, !saving else { return }
                runtimeID = instances[index].id
                saveError = nil
                render()
            }
            control.setAccessibilityIdentifier("model-auto-compaction-runtime")
            picker = control
            form.row(L10n.text("代理"), control)
        } else if let current {
            form.row(L10n.text("代理"), ToolUI.label(current.name))
        }
        if let current {
            switch original {
            case .failure(let error): form.note(AppProblem.failure(error, source: "读取自动压缩设置").localizedDetail)
            case .success:
                if let input = RuntimeAutoCompactionInput(current.typeId) {
                    let field = ProviderSettingsLayout.field(input.label, editedValue ?? originalText, prompt: L10n.text("代理默认")) { [weak self] text in
                        guard let self else { return }
                        editedValue = text == originalText ? nil : text
                        saveError = nil
                        updateControls()
                    }
                    field.setAccessibilityIdentifier("model-auto-compaction-value")
                    valueField = field
                    form.row(input.label, field)
                    form.note(clearingOnly ? L10n.text("此实例当前无法使用此模型。留空可清除已保存的设置。") :
                        L10n.text("{value} 留空使用代理默认值，保存后从下一轮生效。", input.guidance))
                } else {
                    let value = ToolUI.label(originalText.isEmpty ? L10n.text("跟随代理设置") : originalText)
                    value.setAccessibilityIdentifier("model-auto-compaction-saved-value")
                    form.row(L10n.text("已保存的选项"), value)
                    form.note(L10n.text("在代理提供此模型的压缩选项时，可设置新值。"))
                }
            }
        }
        let issue = ToolUI.label("", lines: 0)
        issue.textColor = .systemRed
        form.add(issue)
        self.issue = issue

        let undo = ToolButton(L10n.text("撤销修改")) { [weak self] in
            self?.editedValue = nil
            self?.saveError = nil
            self?.render()
        }
        let cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in self?.close() }
        let acp = current?.typeId.usesACPClient == true
        let save = ToolButton(acp ? L10n.text("恢复代理默认") : L10n.text("保存"), key: acp ? "" : "\r") { [weak self] in self?.commit() }
        save.setAccessibilityIdentifier("model-auto-compaction-save")
        saveButton = save
        undoButton = undo
        cancelButton = cancel
        let page = ProviderSettingsLayout.page(SettingsControls.scroll(form, inset: 6), footer: ToolUI.row(undo, NSView(), cancel, save))
        view.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(page, in: view)
        updateControls()
    }

    private func updateControls() {
        let locked = editedValue == nil && !saving ? nil : L10n.text("保存或撤销修改后可切换代理。")
        if let picker { ProviderSettingsLayout.disabled(picker, when: locked) }
        undoButton?.isHidden = editedValue == nil || picker == nil
        undoButton?.isEnabled = !saving
        cancelButton?.isEnabled = !saving
        valueField?.isEnabled = !saving
        if let saveButton {
            saveButton.showFeedback(saving ? .reading : .idle)
            ProviderSettingsLayout.disabled(saveButton, when: disabledReason)
        }
        issue?.stringValue = saveError ?? ""
        issue?.isHidden = saveError == nil
    }

    private func commit() {
        guard disabledReason == nil, let current else { return }
        let setting: AutoCompactionSetting?
        if current.typeId.usesACPClient {
            setting = nil
        } else {
            guard let input = RuntimeAutoCompactionInput(current.typeId), let editedValue else { return }
            let text = editedValue.trimmingCharacters(in: .whitespacesAndNewlines)
            setting = text.isEmpty ? nil : input.setting(text)
            guard text.isEmpty || setting != nil else {
                saveError = input.formatError
                updateControls()
                return
            }
        }
        saving = true
        updateControls()
        store.saveRuntimeModelAutoCompaction(runtimeID: current.id, model: target.model, setting: setting) { [weak self] result in
            guard let self else { return }
            saving = false
            switch result {
            case .success: close()
            case .failure(let error):
                saveError = AppProblem.failure(error, source: "保存自动压缩设置").localizedDetail
                updateControls()
            }
        }
    }
}
