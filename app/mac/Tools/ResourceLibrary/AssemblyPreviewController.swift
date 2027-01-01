import AppKit
import VeluneBindings

/// The same working directories and model identities used by the composer.
/// A route alone cannot predict which provider will handle a dispatch.
@MainActor struct AssemblyChoices {
    let source: LibraryNode
    let model: ResourceAssemblyModel

    func projects(runtimeID: String?) -> [(String, String)] {
        let all = source.store.directory.workingDirectoryProjects
        let projects = runtimeID.map { all[$0] ?? [] } ?? all.values.flatMap { $0 }
        var seen = Set<String>()
        return projects.flatMap { p in
            p.directories.filter { seen.insert($0).inserted }.map { (L10n.text("{0}（{1}）", p.name, $0), $0) }
        }.sorted { $0.0.localizedStandardCompare($1.0) == .orderedAscending }
    }

    struct Choice {
        let title: String
        let provider: String?
        let model: String
        let window: UInt32?
    }

    func models(_ id: String) -> [Choice] {
        func title(_ displayName: String, provider: String?, id: String) -> String {
            let details = [provider, id == displayName ? nil : id].compactMap { $0 }
            return details.isEmpty ? displayName : L10n.text("{0}（{1}）", displayName, details.joined(separator: L10n.text("，")))
        }
        let providers = source.store.providers
        model.loadModels(runtimeID: id)
        return (model.models[id] ?? []).compactMap { entry in
            switch entry.selection {
            case .native(let provider, let name):
                return Choice(title: title(entry.name, provider: provider, id: name),
                              provider: provider, model: name, window: nil)
            case .managed(let key):
                for provider in providers {
                    if let spec = provider.models.first(where: { $0.recordKey == key }) {
                        return Choice(title: title(spec.displayName, provider: provider.name, id: spec.providerModelId),
                                      provider: provider.id, model: spec.providerModelId, window: spec.contextWindow)
                    }
                }
                return nil
            }
        }
    }
}

@MainActor final class AssemblyPreviewController: NSViewController {
    private let source: LibraryNode
    private let model: ResourceAssemblyModel
    private let choices: AssemblyChoices
    private var runtimeID: String?
    private var project: String?
    private var selected: AssemblyChoices.Choice?
    private var directories: [(String, String)] = []
    private var options: [AssemblyChoices.Choice] = []
    private var runtimes: [ResourceRuntime] = []
    private var lastContext: AssemblyContext?
    private var lastRules: [AssemblyRule]?
    private var decisions: [String: AssemblyDecision]?
    private var observation: ToolObservation?
    private let table = ToolTable(label: L10n.text("启动预览"))
    private let status = ToolUI.label(secondary: true, lines: 0)
    private let windowSize = ToolUI.label(secondary: true)
    var edit: ((AssemblyRule?, String, AssemblyCondition) -> Void)?

    private lazy var runtime = ToolPicker([], selected: -1) { [weak self] index in
        guard let self else { return }
        runtimeID = runtimes[index].runtimeId
        selected = nil
        render()
    }
    private lazy var location = ToolPicker([], selected: -1) { [weak self] index in
        guard let self else { return }
        project = index == 0 ? nil : directories[index-1].1
        render()
    }
    private lazy var engine = ToolPicker([], selected: -1) { [weak self] index in
        guard let self else { return }
        selected = index == 0 ? nil : options[index-1]
        render()
    }
    private lazy var change = ToolButton(L10n.text("编辑条件…")) { [weak self] in
        guard let self, let id = table.selection.first else { return }
        open(id)
    }

    init(source: LibraryNode, model: ResourceAssemblyModel, runtimeID: String?) {
        self.source = source
        self.model = model
        self.choices = AssemblyChoices(source: source, model: model)
        self.runtimeID = runtimeID
        super.init(nibName: nil, bundle: nil)
    }
    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        table.detailLines = 2
        table.setAccessibilityIdentifier("assembly-preview")
        table.activate = { [weak self] id in self?.open(id) }
        table.selectionChanged = { [weak self] in self?.updateButton() }
        for item in [runtime, location, engine] {
            item.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        let grid = ToolUI.form([(L10n.text("代理"), runtime), (L10n.text("项目路径"), location),
                                (L10n.text("提供商与模型"), engine)])
        let scroll = table.scrollHost()
        let footer = ToolUI.row(status, NSView(), change)
        let stack = ToolUI.column([grid, windowSize, scroll, footer], spacing: 10)
        ToolUI.pin(stack, in: view)
        for part in [grid, windowSize, scroll, footer] { ToolUI.width(part, in: stack) }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        changes.watch(source.library)
        changes.watch(source.store.directory)
        changes.watch(source.store)
        observation = changes
        render()
    }

    private func open(_ id: String) {
        guard let facts = lastContext, decisions != nil else { return }
        let rule = winningRule(id)
        let seed = AssemblyCondition(project: facts.project, agentKind: facts.agentKind,
                                     provider: facts.provider, model: facts.model, device: nil, runtimeId: facts.runtimeId)
        edit?(rule, id, seed)
    }

    private func winningRule(_ id: String) -> AssemblyRule? {
        guard case .rule(let ruleID) = decisions?[id]?.source else { return nil }
        return model.rules.first { $0.id == ruleID }
    }

    private func updateButton() {
        change.isEnabled = decisions != nil && !table.selection.isEmpty && !model.isWorking
        change.title = table.selection.first.flatMap(winningRule) == nil ? L10n.text("添加条件…") : L10n.text("编辑条件…")
    }

    private func render() {
        runtimes = source.catalog.runtimes
        let index = runtimes.firstIndex { $0.runtimeId == runtimeID } ?? (runtimes.isEmpty ? -1 : 0)
        runtime.replace(runtimes.map(\.name), selected: index)
        guard index >= 0 else {
            table.apply([])
            decisions = nil
            lastContext = nil
            windowSize.isHidden = true
            status.stringValue = L10n.text("还没有代理。")
            updateButton()
            return
        }
        let agent = runtimes[index]
        if runtimeID != agent.runtimeId { runtimeID = agent.runtimeId; selected = nil }
        directories = choices.projects(runtimeID: agent.runtimeId)
        if !directories.contains(where: { $0.1 == project }) { project = nil }
        location.replace([L10n.text("不指定目录")] + directories.map(\.0),
                         selected: directories.firstIndex { $0.1 == project }.map { $0 + 1 } ?? 0)
        options = choices.models(agent.runtimeId)
        let chosen = options.firstIndex { $0.provider == selected?.provider && $0.model == selected?.model }
        selected = chosen.map { options[$0] }
        engine.replace([L10n.text("代理默认")] + options.map(\.title), selected: chosen.map { $0 + 1 } ?? 0)
        let matching = L10n.text("未指定的模型或提供商不会匹配相应条件。")
        engine.toolTip = matching
        engine.setAccessibilityHelp(matching)
        windowSize.stringValue = selected?.window.map { L10n.text("上下文 {value}", TokenCount.format($0)) } ?? ""
        windowSize.isHidden = windowSize.stringValue.isEmpty
        let facts = AssemblyContext(project: project, agentKind: agent.kind, provider: selected?.provider,
                                    model: selected?.model, device: source.node.id, runtimeId: agent.runtimeId)
        if lastContext != facts || lastRules != model.rules {
            lastRules = model.rules
            lastContext = facts
            decisions = nil
            model.preview(facts) { [weak self] result in
                guard let self, lastContext == facts else { return }
                decisions = Dictionary(uniqueKeysWithValues: result.map { ($0.templateId, $0) })
                render()
            }
        }
        let items = source.catalog.summaries.filter { !$0.isVeluneMCP }
        status.stringValue = decisions == nil ? L10n.text("正在读取…") : items.isEmpty ?
            L10n.text("资源库中还没有资源") : L10n.text("新会话仍会读取代理配置。")
        table.apply(decisions == nil ? [] : items.map { item in
            let rule = winningRule(item.id)
            let state = source.catalog.state(item.id, agent.runtimeId)
            let limit = sessionResourceLimitation(agentKind: agent.kind, kind: item.kind)
            let outcome: String
            if decisions?[item.id]?.enabled == true {
                outcome = limit.map { L10n.diagnostic($0) } ?? L10n.text("按规则加载")
            } else { outcome = decisions?[item.id] == nil ? L10n.text("没有匹配的条件") : L10n.text("按规则停用") }
            var details = [item.kind.templateTitle]
            if let name = rule?.name, name != item.name { details.append(name) }
            if rule == nil, let other = model.rules.first(where: { $0.templateIds.contains(item.id) }) {
                details.append(other.condition.summary { kind in
                    runtimes.first { $0.kind == kind }?.name ?? kind
                })
            }
            if state.isEnabled { details.append(L10n.text("代理配置：{value}", state.title)) }
            let info = details.joined(separator: L10n.text("，"))
            let help = [item.name, info, outcome].joined(separator: "\n")
            return .init(id: item.id, title: item.name, detail: info, trailing: outcome,
                         symbol: item.kind.templateSymbol, help: help)
        })
        updateButton()
    }
}
