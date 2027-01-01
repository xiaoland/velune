import AppKit
import VeluneBindings

@MainActor final class ProviderImportController: NSViewController, NSSearchFieldDelegate {
    static let sheetSize = NSSize(width: 760, height: 530)
    private let store: DeviceStore
    private let dismissAction: (() -> Void)?
    private let onImport: (() -> Void)?
    private let back: (() -> Void)?
    private var sourceInstanceID: String?
    private var plan: DeviceStore.ProviderImportPlan?
    private var preview: ProviderImportPreview? { plan?.preview }
    private var selectedModels: [String: Set<String>] = [:]
    private var collapsed: Set<String> = []
    private var replaceExisting: Bool { replaceOption.state == .on }
    private var failure: String?
    private var shownInstances: [RuntimeInstance] = []
    private let candidates = ImportCandidateTable()
    private let details = NSPopover()
    private let emptyTitle = ToolUI.heading("")
    private let emptyDetail = SettingsControls.label("", secondary: true)
    private lazy var empty = ToolUI.column([emptyTitle, emptyDetail], spacing: 6)
    private let status = ToolUI.label("", secondary: true, lines: 2)
    private let summary = ToolUI.label("", secondary: true)
    private let risk = ToolUI.label(L10n.text("替换会更新所选提供商的认证和模型配置，移除未选模型，并清除对这些模型的已有选择。"), lines: 0)
    private lazy var warnings = ToolButton("") { [weak self] in self?.showWarnings() }
    private lazy var replaceOption = ToolToggle(L10n.text("允许替换已导入的提供商"), checked: false) { [weak self] _ in
        guard let self else { return }
        for item in preview?.providers ?? [] where !enabled(item) { selectedModels[item.id] = nil }
        renderModels()
    }
    private let search = NSSearchField()
    private lazy var available = ToolToggle(L10n.text("仅可导入"), checked: false) { [weak self] _ in self?.filterChanged() }
    private lazy var chosen = ToolToggle(L10n.text("仅看已选"), checked: false) { [weak self] _ in self?.filterChanged() }
    private lazy var filters = ToolUI.row(search, available, chosen)
    private lazy var source = ToolPicker([L10n.text("无可用代理")], selected: 0) { [weak self] index in
        guard let self, shownInstances.indices.contains(index) else { return }
        selectSource(shownInstances[index].id)
    }
    private lazy var observation = ToolObservation { [weak self] in self?.updateActions() }
    private lazy var read = ToolButton(L10n.text("读取配置")) { [weak self] in self?.readSource() }
    private lazy var add = ToolButton(L10n.text("导入所选"), key: "\r") { [weak self] in self?.apply() }

    init(store: DeviceStore, dismiss: (() -> Void)? = nil, onImport: (() -> Void)? = nil, back: (() -> Void)? = nil) {
        self.store = store
        dismissAction = dismiss
        self.onImport = onImport
        self.back = back
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = Self.sheetSize
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    private var supportedInstances: [RuntimeInstance] { store.runtimeInstances.filter { instance in store.providerImportTypes.contains { $0.id == instance.typeId } } }
    private var selections: [ImportSelection] {
        (preview?.providers ?? []).filter { enabled($0) }.compactMap { provider in
            guard let selected = selectedModels[provider.id], !selected.isEmpty else { return nil }
            let ids = provider.models.filter { $0.canImport && selected.contains($0.id) }.map(\.id)
            guard !ids.isEmpty else { return nil }
            return ImportSelection(providerId: provider.id, candidateKeys: ids)
        }
    }

    override func loadView() {
        search.placeholderString = L10n.text("搜索提供商、模型或 ID")
        search.setAccessibilityLabel(L10n.text("搜索提供商、模型或 ID"))
        search.delegate = self
        source.setAccessibilityLabel(L10n.text("导入来源"))
        source.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        source.widthAnchor.constraint(lessThanOrEqualToConstant: 300).isActive = true
        candidates.toggle = { [weak self] item in
            guard let self, !store.isUpdatingProviderImport, item.blocked == nil else { return }
            let id = item.provider.id
            if item.state == .on { selectedModels[id]?.subtract(item.keys) }
            else { selectedModels[id, default: []].formUnion(item.keys) }
            renderModels()
        }
        candidates.disclosure = { [weak self] item in
            guard let self else { return }
            if item.expanded { collapsed.insert(item.provider.id) } else { collapsed.remove(item.provider.id) }
            renderModels()
        }
        candidates.inspect = { [weak self] item, anchor in self?.showDetails(item, at: anchor) }
        let top = ToolUI.column([ToolUI.row(ToolUI.heading(L10n.text("导入提供商")), NSView(), ToolUI.label(L10n.text("来源")), source, read), status, filters])
        let content = NSView()
        ToolUI.pin(candidates.scroll, in: content)
        empty.alignment = .centerX
        emptyDetail.alignment = .center
        ToolUI.center(empty, in: content)
        let cancel = ToolButton(L10n.text("取消"), key: back == nil ? "\u{1b}" : "") { [weak self] in self?.close() }
        summary.toolTip = L10n.text("原代理文件保留，导入不会自动切换会话的模型。")
        risk.textColor = .systemOrange
        let controls = ToolUI.row(summary, NSView(), warnings, replaceOption, cancel, add)
        if let back { controls.insertArrangedSubview(ToolButton(L10n.text("上一步"), key: "\u{1b}", perform: back), at: 4) }
        let footer = ToolUI.column([risk, controls])
        view = ProviderSettingsLayout.page(content, header: top, footer: footer)
        observation.watch(store)
        showPreview(nil)
    }

    private func close() {
        if let dismissAction { dismissAction() }
        else { presentingViewController?.dismiss(self) }
    }

    private func selectSource(_ id: String?) {
        sourceInstanceID = id
        showPreview(nil)
    }

    func controlTextDidChange(_ notification: Notification) {
        guard (search.currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        filterChanged()
    }

    private func filterChanged() {
        collapsed.removeAll()
        renderModels()
    }

    private func enabled(_ provider: ImportProviderCandidate) -> Bool { provider.canImport && (!provider.alreadyImported || replaceExisting) }

    private func renderModels() {
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        var rows: [ImportCandidateTable.Row] = []
        for provider in preview?.providers ?? [] {
            let selected = selectedModels[provider.id] ?? []
            let allowed = enabled(provider)
            let matches = query.isEmpty || provider.name.localizedCaseInsensitiveContains(query)
                || provider.sourceProviderId.localizedCaseInsensitiveContains(query)
            let models = provider.models.filter { model in
                (available.state == .off || (allowed && model.canImport)) &&
                (chosen.state == .off || selected.contains(model.id)) &&
                (matches || model.name.localizedCaseInsensitiveContains(query) || model.providerModelId.localizedCaseInsensitiveContains(query))
            }
            guard !models.isEmpty || (matches && provider.models.isEmpty && available.state == .off && chosen.state == .off) else { continue }
            let keys = allowed ? models.filter(\.canImport).map(\.id) : []
            let count = keys.filter { selected.contains($0) }.count
            let blocked = !provider.canImport ? provider.issues.first.map { L10n.diagnostic($0) } ?? L10n.text("此提供商不可导入。") :
                !allowed ? L10n.text("已导入，允许替换后可重新选择。") : keys.isEmpty ? L10n.text("没有可导入的模型。") : nil
            let prefix = provider.alreadyImported ? L10n.text("已存在，") : provider.issues.isEmpty ? "" : L10n.text("有提示，")
            let status = !provider.canImport ? L10n.text("不可导入") : !allowed ? L10n.text("已存在，默认跳过") :
                keys.isEmpty ? L10n.text("无可导入模型") : L10n.text("{0}已选 {1} / {2}", prefix, count, keys.count)
            let expanded = !collapsed.contains(provider.id)
            rows.append(.init(provider: provider, model: nil, keys: keys, state: count == 0 ? .off : count == keys.count ? .on : .mixed,
                              status: status, blocked: blocked, expanded: expanded))
            if expanded {
                for model in models {
                    let reason = model.canImport ? blocked : model.issues.first.map { L10n.diagnostic($0) } ?? L10n.text("不支持此模型。")
                    let state = !model.canImport ? L10n.text("不支持") : model.issues.isEmpty ? "" : L10n.text("有提示")
                    rows.append(.init(provider: provider, model: model, keys: [model.id], state: selected.contains(model.id) ? .on : .off,
                                      status: state, blocked: reason))
                }
            }
        }
        candidates.rows = rows
        candidates.scroll.isHidden = rows.isEmpty
        empty.isHidden = !rows.isEmpty
        if rows.isEmpty {
            let message: (String, String)
            if let preview {
                if preview.providers.isEmpty { message = (L10n.text("没有发现提供商"), L10n.text("此代理没有可读取的提供商配置。")) }
                else if chosen.state == .on && selections.isEmpty { message = (L10n.text("尚未选择模型"), L10n.text("关闭“仅看已选”后可继续选择。")) }
                else { message = (L10n.text("没有匹配的模型"), L10n.text("尝试其他关键词或关闭筛选。")) }
            } else if shownInstances.isEmpty {
                message = (L10n.text("没有可导入的代理"), L10n.text("请先在代理设置中配置支持提供商导入的代理。"))
            } else {
                message = (L10n.text("读取代理配置"), L10n.text("选择已配置的代理，然后读取提供商与模型预览。"))
            }
            emptyTitle.stringValue = message.0
            emptyDetail.stringValue = message.1
        }
        risk.isHidden = !replaceExisting
        updateActions()
    }

    private func showDetails(_ item: ImportCandidateTable.Row, at anchor: NSView) {
        let form = SettingsFormView()
        let provider = item.provider
        form.add(SettingsControls.identifier(item.name))
        if let model = item.model {
            if model.providerModelId != item.name { form.add(SettingsControls.identifier(model.providerModelId)) }
            form.note(provider.name)
            for issue in model.issues { form.note(L10n.diagnostic(issue)) }
            form.row(L10n.text("上下文窗口"), ToolUI.label(model.contextWindow.map { TokenCount.format($0) } ?? L10n.text("未知")))
            form.row(L10n.text("最大输出"), ToolUI.label(model.maxOutputTokens.map { TokenCount.format($0) } ?? L10n.text("未知")))
            form.row(L10n.text("推理强度"), ToolUI.label(model.reasoningLevels.isEmpty ? L10n.text("未声明") : model.reasoningLevels.joined(separator: L10n.text("、")), lines: 0))
        } else {
            if provider.sourceProviderId != item.name { form.add(SettingsControls.identifier(provider.sourceProviderId)) }
            form.row(L10n.text("协议"), ToolUI.label(provider.protocol.flatMap { id in store.protocols.first { $0.id == id }?.name } ?? L10n.text("不支持的协议")))
            if let address = provider.endpoint, !address.isEmpty { form.add(SettingsControls.identifier(address)) }
            if !provider.credentialStatus.isEmpty { form.note(L10n.text(provider.credentialStatus)) }
            for issue in provider.issues { form.note(L10n.diagnostic(issue)) }
        }
        popover(form, at: anchor)
    }

    private func showWarnings() {
        let form = SettingsFormView()
        for warning in preview?.warnings ?? [] { form.note(L10n.diagnostic(warning)) }
        popover(form, at: warnings)
    }

    private func popover(_ form: SettingsFormView, at anchor: NSView) {
        let controller = NSViewController()
        controller.view = SettingsControls.scroll(form, inset: 16)
        details.behavior = .transient
        details.contentViewController = controller
        details.contentSize = NSSize(width: 380, height: 205)
        details.show(relativeTo: anchor.bounds, of: anchor, preferredEdge: .minX)
    }

    private func updateActions() {
        let instances = supportedInstances
        if shownInstances != instances {
            shownInstances = instances
            let index = instances.firstIndex(where: { $0.id == sourceInstanceID }) ?? 0
            source.replace(instances.isEmpty ? [L10n.text("无可用代理")] : instances.map(\.name), selected: index)
            let next = instances.isEmpty ? nil : instances[index].id
            if next != sourceInstanceID { selectSource(next); return }
        }
        let busy = store.isUpdatingProviderImport
        let pending = selections
        candidates.busy = busy
        ToolUI.availability(replaceOption, blocked: busy ? L10n.text("正在处理配置。") : nil, help: L10n.text("以本次选择重建提供商，移除未选模型。"))
        let unavailable = store.isPreview ? L10n.text("需要已连接的执行设备。") : store.authenticationRunning ? L10n.text("请先完成登录。") : nil
        ProviderSettingsLayout.disabled(read, when: unavailable ?? (busy ? L10n.text("正在读取配置。") : sourceInstanceID == nil ? L10n.text("没有可导入的代理。") : nil))
        ProviderSettingsLayout.disabled(add, when: unavailable ?? (busy ? L10n.text("正在处理配置。") : pending.isEmpty ? L10n.text("请选择可导入的模型。") : nil))
        ProviderSettingsLayout.disabled(source, when: busy ? L10n.text("正在读取配置。") : instances.isEmpty ? L10n.text("没有支持导入的代理。") : nil)
        status.stringValue = failure ?? unavailable ?? (busy ? L10n.text("正在处理配置…") : "")
        status.toolTip = status.stringValue
        status.isHidden = status.stringValue.isEmpty
        read.title = preview == nil ? (failure == nil ? L10n.text("读取配置") : L10n.text("重试读取")) : L10n.text("重新读取")
        summary.stringValue = preview == nil ? "" : L10n.text("已选 {0} 个提供商，{1} 个模型", pending.count, pending.reduce(0) { $0 + $1.candidateKeys.count })
    }

    private let readFeedback = ReloadFeedback()

    private func readSource() {
        guard let id = sourceInstanceID, read.isEnabled, readFeedback.phase != .reading else { return }
        readFeedback.begin()
        read.observeFeedback(readFeedback)
        failure = nil
        store.previewProviderImport(runtimeID: id) { [weak self] result in
            guard let self else { return }
            readFeedback.finish(succeeded: sourceInstanceID == id && (try? result.get()) != nil)
            guard sourceInstanceID == id else { return }
            switch result {
            case .success(let plan): showPreview(plan)
            case .failure(let error):
                failure = L10n.diagnostic(error.localizedDescription)
                updateActions()
            }
        }
    }

    private func showPreview(_ plan: DeviceStore.ProviderImportPlan?) {
        self.plan = plan
        failure = nil
        search.stringValue = ""
        replaceOption.state = .off
        available.state = .off
        chosen.state = .off
        selectedModels.removeAll()
        filters.isHidden = preview?.providers.isEmpty != false
        replaceOption.isHidden = preview?.providers.contains(where: \.alreadyImported) != true
        let count = preview?.warnings.count ?? 0
        warnings.isHidden = count == 0
        warnings.title = L10n.text("读取提示（{value}）", count)
        filterChanged()
    }

    #if VELUNE_DEV_CHECKS
    func installPreviewForCheck(_ preview: ProviderImportPreview) {
        _ = view
        source.replace([preview.sourceLabel], selected: 0)
        showPreview(.init(gatewayID: store.gateway.id, preview: preview))
    }
    #endif

    private func apply() {
        guard let plan, add.isEnabled else { return }
        failure = nil
        store.applyProviderImport(plan, selections: selections, conflicts: replaceExisting ? .replaceExisting : .keepExisting) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success:
                close()
                onImport?()
            case .failure(let error):
                failure = L10n.diagnostic(error.localizedDescription)
                updateActions()
            }
        }
    }
}
