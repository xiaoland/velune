import AppKit
import VeluneBindings

@MainActor
final class HarnessImportController: SettingsSheetController {
    struct Source {
        let store: DeviceStore
        let runtime: AgentRuntimeSummary
        let title: String
        @MainActor var key: EnvironmentPath.Key { .init(peer: store.peerID, runtime: runtime.id) }
    }

    private enum Scan {
        case loading(UUID)
        case failed(String)
        case results([HarnessDiscoveryCandidate])
    }

    /// A rescan generates new harness IDs. The scanner deduplicates installations
    /// by type and settings within one environment (see local/discovery.rs).
    private enum Installation: Hashable {
        case discovered(RuntimeKind, [String: String])
        case listed(String)
    }

    private func installation(_ item: HarnessDiscoveryCandidate) -> Installation {
        if source?.runtime.kind == .cohubRuntime { return .listed(item.harness.id) }
        return .discovered(item.harness.typeId, item.harness.settings)
    }

    typealias ScanResult = Result<[HarnessDiscoveryCandidate], Error>
    typealias ImportResult = Result<DeviceStore.HarnessImportReceipt, Error>
    typealias Discover = @MainActor (Source, @escaping (ScanResult) -> Void) -> Void
    typealias Import = @MainActor (Source, [AgentHarnessInput], @escaping (ImportResult) -> Void) -> Void

    private let read: Discover
    private let write: Import
    private let sources: [Source]
    private var source: Source?
    private let openVerification: (URL) -> Void
    var didFinish: ((String?, [RuntimeInstance]) -> Void)?
    private var observation: ToolObservation?
    private var scan = Scan.results([])
    private var selection: Set<Installation> = []
    private var imported: [RuntimeInstance] = []
    private(set) var accounts: [CohubAuthController] = []
    private var saving = false
    private struct ImportIssue {
        let failed: Set<Installation>
        let detail: String
    }
    private var saveError: ImportIssue?
    private var settingUp = false
    private var ended = false
    private let heading = ToolUI.heading(L10n.text("导入代理"))
    private let location = SettingsControls.label(L10n.text("运行环境"))
    private lazy var picker = SettingsControls.popup(L10n.text("运行环境"), options: sources.map(\.title),
                                                     selected: sources.firstIndex { $0.key == source?.key } ?? -1) { [weak self] index in
        guard let self, !saving, imported.isEmpty, sources.indices.contains(index), source?.key != sources[index].key else { return }
        select(sources[index])
    }
    private let refresh = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("重新扫描"))
    private let manual = WorkspaceActionButton(symbol: "plus", label: L10n.text("手动配置…"))
    private lazy var top: NSStackView = {
        refresh.perform = { [weak self] in self?.discover() }
        manual.perform = { [weak self] in self?.openManual() }
        manual.setAccessibilityIdentifier("import-manual")
        let row = ToolUI.row(location, picker, refresh, manual)
        picker.setContentHuggingPriority(.defaultLow, for: .horizontal)
        picker.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        picker.lineBreakMode = .byTruncatingMiddle
        picker.setAccessibilityIdentifier("import-environment")
        refresh.setAccessibilityIdentifier("import-refresh")
        let content = ToolUI.column([heading, row], spacing: 12)
        content.edgeInsets = NSEdgeInsets(top: 0, left: 16, bottom: 0, right: 16)
        row.widthAnchor.constraint(equalTo: content.widthAnchor, constant: -32).isActive = true
        return content
    }()
    override var sectionBar: NSView? { top }

    private lazy var cancel = cancelButton { [weak self] in
        guard let self else { return }
        if !imported.isEmpty && !settingUp { setup() } else { finish() }
    }
    private lazy var primary = primaryButton("") { [weak self] in
        guard let self else { return }
        if settingUp { finish() }
        else if scanFailed { discover() }
        else if !available.isEmpty { save() }
        else { finish() }
    }
    private weak var selectAll: NSButton?
    private weak var importProviders: NSButton?

    init(sources: [Source], initial: EnvironmentPath.Key?, openVerification: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) },
         discover: @escaping Discover = { source, done in
             source.store.discoverAgentHarnesses(in: EnvironmentConnectionID(source.runtime.id), completion: done)
         }, submit: @escaping Import = { source, items, done in source.store.importHarnesses(items, completion: done) }) {
        self.read = discover
        self.write = submit
        self.sources = sources
        source = sources.first(where: { $0.key == initial }) ?? sources.first(where: { $0.runtime.builtIn }) ?? sources.first
        self.openVerification = openVerification
        super.init()
        preferredContentSize = NSSize(width: 590, height: 460)
    }

    convenience init(store: DeviceStore, startingEnvironmentID: String? = nil,
                     openVerification: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) }) {
        let sources = store.executionEnvironments.filter { $0.capabilities.processExecution || $0.kind == .cohubRuntime }.map {
            Source(store: store, runtime: $0, title: $0.agentLocation(on: store))
        }
        self.init(sources: sources, initial: .init(peer: store.peerID, runtime: startingEnvironmentID), openVerification: openVerification)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidLoad() {
        super.viewDidLoad()
        actions(trailing: [cancel, primary])
        guard let source else {
            picker.superview?.isHidden = true
            form.note(L10n.text("请先添加可执行命令的运行环境。"))
            updateActions()
            return
        }
        select(source)
    }

    override func viewWillDisappear() {
        super.viewWillDisappear()
        accounts.forEach { $0.stop() }
    }

    var selectedEnvironmentID: String? { source?.runtime.id }
    private var canImport: Bool { source?.runtime.capabilities.interactiveStdio == true || source?.runtime.kind == .cohubRuntime }
    private var scanning: Bool { if case .loading = scan { true } else { false } }
    private var scanFailed: Bool { if case .failed = scan { true } else { false } }
    var candidates: [HarnessDiscoveryCandidate] { if case .results(let items) = scan { items } else { [] } }
    private var available: [HarnessDiscoveryCandidate] { canImport ? candidates.filter { $0.supported && !$0.alreadyConfigured } : [] }
    private var selected: [HarnessDiscoveryCandidate] { available.filter { selection.contains(installation($0)) } }

    private func select(_ value: Source) {
        source = value
        selection.removeAll()
        picker.toolTip = value.title
        observation = ToolObservation { [weak self] in self?.updateActions() }
        observation?.watch(value.store)
        discover()
    }

    private func discover() {
        guard let source, !saving, !settingUp, imported.isEmpty else { return }
        let request = UUID()
        scan = .loading(request)
        saveError = nil
        render()
        read(source) { [weak self] result in
            guard let self, !ended, !settingUp, case .loading(let current) = scan, current == request else { return }
            switch result {
            case .success(let items):
                scan = .results(items)
                selection.formIntersection(available.map(installation))
            case .failure(let error):
                scan = .failed(AppProblem.failure(error, source: L10n.text("发现代理")).localizedDetail)
            }
            render()
        }
    }

    private func render() {
        guard let source else { return }
        form.clear()
        switch scan {
        case .loading:
            form.add(waiting(L10n.text("正在查找代理…")))
        case .failed(let detail):
            form.section(L10n.text("无法扫描运行环境"))
            showProblem(detail)
        case .results(let items) where items.isEmpty:
            form.section(L10n.text("未找到代理"))
            if source.runtime.kind == .cohubRuntime { form.note(L10n.text("Cohub 未报告可用代理。")) }
            else if canImport { form.note(L10n.text("请在此环境安装代理，或手动填写程序路径。")) }
        case .results:
            if let saveError {
                form.section(imported.isEmpty ? L10n.text("导入失败")
                    : L10n.text("已导入 {0} 项，{1} 项失败", imported.count, saveError.failed.count))
                showProblem(saveError.detail)
            }
            if !canImport {
                form.note(L10n.text("此环境仅可查看安装。请切换环境导入代理。"))
                for candidate in candidates { form.add(HarnessCandidateRow(candidate)) }
            } else {
                renderCandidates()
            }
        }
        updateActions()
    }

    private func showProblem(_ detail: String) {
        let lines = detail.split(maxSplits: 1, whereSeparator: \.isNewline)
        let label = SettingsControls.label(lines.first.map(String.init) ?? detail)
        label.textColor = .systemRed
        label.isSelectable = true
        form.add(label)
        if lines.count > 1 {
            let rest = SettingsControls.label(String(lines[1]), secondary: true)
            rest.isSelectable = true
            form.disclosure(L10n.text("诊断详情"), content: rest)
        }
    }

    private func renderCandidates() {
        let choices = available
        if !choices.isEmpty {
            let all = ToolToggle(L10n.text("全选"), checked: false) { [weak self] _ in
                guard let self, !saving else { return }
                selection = selected.count == available.count ? [] : Set(available.map(installation))
                render()
            }
            all.allowsMixedState = true
            all.setAccessibilityIdentifier("import-select-all")
            let toggle = choices.count > 1 ? all : nil
            form.section(L10n.text("可导入"), trailing: toggle)
            selectAll = toggle
            if source?.runtime.kind == .cohubRuntime, let detail = choices.first?.detail, !detail.isEmpty {
                form.note(L10n.text(detail))
            }
            let names = Dictionary(grouping: choices, by: { $0.harness.name })
            for candidate in choices {
                let key = installation(candidate)
                let duplicate = names[candidate.harness.name, default: []].count > 1
                let row = HarnessCandidateRow(candidate, selected: selection.contains(key),
                                              showPath: duplicate, selectionDisabled: saving) { [weak self] checked in
                    guard let self, !saving else { return }
                    if checked { selection.insert(key) } else { selection.remove(key) }
                    updateActions()
                }
                form.add(row)
            }
        }
        let added = candidates.filter(\.alreadyConfigured)
        let unsupported = candidates.filter { !$0.supported && !$0.alreadyConfigured }
        func group(_ title: String, _ entries: [HarnessDiscoveryCandidate], showReason: Bool) {
            guard !entries.isEmpty else { return }
            form.group()
            let content = SettingsFormView()
            for candidate in entries { content.add(HarnessCandidateRow(candidate, showAvailability: showReason)) }
            form.disclosure(title, content: content, expanded: choices.isEmpty,
                            summary: DisclosureSectionView.itemCount(entries.count))
        }
        group(L10n.text("已添加"), added, showReason: false)
        group(L10n.text("不可导入"), unsupported, showReason: true)
    }

    private func updateActions() {
        guard !ended else { return }
        let busy = saving ? L10n.text("正在保存所选代理。") : source?.store.isUpdatingAgents == true ? L10n.text("正在更新代理配置。") : nil
        let locked = !imported.isEmpty || settingUp
        picker.isEnabled = !locked && !saving && sources.count > 1
        refresh.isHidden = locked || scanFailed
        refresh.isEnabled = !scanning && busy == nil
        selectAll?.state = selection.isEmpty ? .off : selection.count == available.count ? .on : .mixed
        selectAll?.isEnabled = !saving
        manual.isHidden = locked || source?.runtime.capabilities.interactiveStdio != true || source?.runtime.kind == .cohubRuntime
        ToolUI.availability(manual, blocked: busy, help: L10n.text("手动配置…"))
        disable(cancel, reason: saving ? busy : nil)
        primary.isHidden = false
        cancel.isHidden = false
        cancel.title = L10n.text("取消")
        if settingUp {
            if let importProviders { disable(importProviders, reason: busy) }
            let pending = accounts.contains { $0.status?.authenticated != true }
            cancel.isHidden = !pending
            cancel.title = L10n.text("稍后设置")
            primary.title = L10n.text("完成")
            primary.isHidden = pending
            disable(primary, reason: nil)
        } else if scanning {
            primary.isHidden = true
        } else if scanFailed {
            primary.title = L10n.text("重试扫描")
            disable(primary, reason: busy)
        } else if available.isEmpty {
            cancel.title = L10n.text("完成")
            primary.isHidden = true
        } else {
            if !imported.isEmpty { cancel.title = needsSetup ? L10n.text("继续设置") : L10n.text("完成") }
            let count = selected.count
            if count == 0 { primary.title = L10n.text("导入所选") }
            else if let saveError, selection.isSubset(of: saveError.failed) {
                primary.title = L10n.text("重试 {value} 项", count)
            } else { primary.title = L10n.text("导入 {value} 项", count) }
            disable(primary, reason: busy ?? (count == 0 ? L10n.text("请选择要导入的代理。") : nil))
        }
    }

    private func openManual() {
        guard let source, !source.store.isUpdatingAgents, !saving else { return }
        let manual = RuntimeEditorController(store: source.store, instance: nil, startingEnvironmentID: source.runtime.id,
                                            fixesEnvironment: true, onSaved: { [weak self] instance in
            guard let self else { return }
            imported.append(instance)
            setup()
        })
        SettingsControls.sheet(self, manual, title: L10n.text("手动配置代理"))
    }

    private func save() {
        let items = selected
        guard let source, !source.store.isUpdatingAgents, !saving, !items.isEmpty else { return }
        saving = true
        saveError = nil
        render()
        write(source, items.map(\.harness)) { [weak self] result in
            guard let self else { return }
            saving = false
            let receipt: DeviceStore.HarnessImportReceipt
            do { receipt = try result.get() }
            catch {
                saveError = ImportIssue(failed: Set(items.map(installation)),
                                        detail: AppProblem.failure(error, source: L10n.text("导入代理")).localizedDetail)
                render()
                return
            }
            let ids = receipt.importedIDs
            scan = .results(candidates.map { item in
                var updated = item
                if ids.contains(item.harness.id) { updated.alreadyConfigured = true }
                return updated
            })
            imported += items.map(\.harness).filter { ids.contains($0.id) }.map {
                RuntimeInstance(enabled: $0.enabled, id: $0.id, name: $0.name, typeId: $0.typeId,
                                gatewayId: $0.gatewayId, settings: $0.settings)
            }
            selection.formIntersection(available.map(installation))
            if receipt.failures.isEmpty { setup() }
            else {
                let detail = receipt.failures.map { L10n.text("{0}：{1}", $0.source, $0.localizedDetail) }.joined(separator: "\n")
                saveError = ImportIssue(failed: selection, detail: detail)
                render()
            }
        }
    }

    private var loginTargets: [RuntimeInstance] {
        guard let source else { return [] }
        return imported.filter { instance in
            instance.enabled && !instance.isCohubRuntimeAgent &&
                source.store.runtimeTypes.contains { $0.id == instance.typeId && $0.runtimeAuthentication }
        }
    }

    private var offersProviderImport: Bool {
        guard let source, source.store.peerID == nil, source.runtime.builtIn, source.runtime.kind != .cohubRuntime else { return false }
        return imported.contains { instance in source.store.providerImportTypes.contains { $0.id == instance.typeId } }
    }

    private var needsSetup: Bool { !loginTargets.isEmpty || offersProviderImport }

    private func setup() {
        guard let source, needsSetup else { finish(); return }
        settingUp = true
        heading.stringValue = L10n.text("已导入 {value} 项", imported.count)
        picker.superview?.isHidden = true
        form.clear()
        let store = source.store
        accounts = loginTargets.map { instance in
            let auth = CohubAuthController(store: store, runtimeID: instance.id, allowsLogout: false,
                                           openVerification: openVerification)
            auth.statusChanged = { [weak self] _ in self?.updateActions() }
            form.section(instance.name)
            form.add(auth.view)
            return auth
        }
        let others = imported.filter { instance in !accounts.contains { $0.runtimeID == instance.id } }
        if !others.isEmpty {
            let names = others.map(\.name).joined(separator: L10n.text("、"))
            form.note(names)
        }
        if offersProviderImport {
            let providers = SettingsControls.button(L10n.text("导入提供商与模型…")) { [weak self, weak store] in
                guard let self, let store, !store.isUpdatingAgents else { return }
                SettingsControls.sheet(self, ProviderImportController(store: store), title: L10n.text("导入提供商与模型"))
            }
            importProviders = providers
            form.add(providers)
        }
        updateActions()
        accounts.forEach { $0.inspect() }
    }

    private func finish() {
        guard !saving, !ended else { return }
        ended = true
        accounts.forEach { $0.stop() }
        dismiss?()
        didFinish?(source?.store.peerID, imported)
    }
}
