import AppKit
import VeluneBindings

/// What the open session should load against what its agent reported, with the manual switches on each row.
@MainActor final class LoadedResourcesController: NSViewController {
    private let model: ResourceAssemblyModel
    private let table = ToolTable(label: L10n.text("当前会话的资源"))
    private let hint = ToolUI.label(L10n.text("双击切换，再次双击撤销。手动设置优先于规则。"), secondary: true, lines: 0)
    private let status = ToolUI.label(secondary: true)
    private var observation: ToolObservation?

    init(model: ResourceAssemblyModel) {
        self.model = model
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        table.titleLines = 1
        table.detailLines = 3
        table.activate = { [weak self] id in
            guard let self, let item = item(id) else { return }
            model.toggle(item)
        }
        table.contextMenu = { [weak self] id in self?.menu(id) }
        let scroll = table.scrollHost()
        let stack = ToolUI.column([hint, status, scroll])
        ToolUI.pin(stack, in: view)
        for child in [hint, status, scroll] { ToolUI.width(child, in: stack) }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        observation = changes
        render()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        model.reload()
    }

    private func item(_ id: String) -> LoadedResource? {
        model.loaded.first { "loaded:" + $0.templateId == id }
    }

    private func render() {
        guard isViewLoaded else { return }
        let rules = model.rules
        table.apply(model.loaded.map { item in
            let source = item.source == .manual ? nil : item.sourceText(rules: rules)
            let lines = [item.stateText, source, item.note.map { L10n.text($0) }]
            let detail = lines.compactMap { $0 }.joined(separator: "\n")
            return .init(id: "loaded:" + item.templateId, title: item.name, detail: detail,
                         trailing: item.source == .manual ? L10n.text("手动") : nil, help: detail)
        })
        hint.isHidden = model.loaded.isEmpty
        status.stringValue = model.loaded.isEmpty ? L10n.text("没有受规则影响的资源") : ""
        status.isHidden = status.stringValue.isEmpty
    }

    private func menu(_ id: String?) -> NSMenu? {
        guard let id, let item = item(id) else { return nil }
        let menu = NSMenu.workspace()
        let manual = item.source == .manual
        menu.command(item.intended ? L10n.text("在本会话中停用") : L10n.text("在本会话中启用"), enabled: !model.isWorking) { [weak self] in
            self?.model.set(item, enabled: !item.intended)
        }
        menu.command(L10n.text("撤销手动设置"), enabled: manual && !model.isWorking) { [weak self] in self?.model.clearOverride(item) }
        return menu
    }
}
