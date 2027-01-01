import AppKit
import VeluneBindings

@MainActor final class NativeResourceController: NSViewController {
    private let store: DeviceStore
    private let library: ResourceLibraryModel
    private let navigator: ResourceLibraryNavigator
    private let kind: RuntimeResourceKind
    private let runtimeID: String
    private let path: String
    private let pane = NSView()
    private let status = ToolUI.label(secondary: true, lines: 3)
    private var observation: ToolObservation?
    private var form: ResourcePreviewController?
    private var imported: ResourceTemplate?
    private lazy var copyOnly = ToolButton(L10n.text("仅收录副本")) { [weak self] in
        guard let self, let imported else { return }
        library.run({ try $0.saveResourceTemplate(imported) }) { [weak self] receipt in
            self?.navigate(to: receipt.summary.id)
        }
    }
    private var notes: [String] = []
    private lazy var open = ToolButton(L10n.text("查看资源库版本")) { [weak self] in
        if let self, let namesake { navigator.selection = .resource(namesake.id) }
    }
    private lazy var adoptOrReplace = ToolButton(L10n.text("接管并同步…")) { [weak self] in self?.confirmAction() }
    private var runtimeName: String { store.runtimeInstances.first { $0.id == runtimeID }?.name ?? runtimeID }
    private var namesake: ResourceTemplateSummary? { imported.flatMap { library.catalog.summary(named: $0.name, kind: kind) } }

    init(store: DeviceStore, library: ResourceLibraryModel, navigator: ResourceLibraryNavigator,
         kind: RuntimeResourceKind, runtimeID: String, path: String) {
        self.store = store
        self.library = library
        self.navigator = navigator
        self.kind = kind
        self.runtimeID = runtimeID
        self.path = path
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let footer = ToolUI.row(status, NSView(), open, adoptOrReplace, copyOnly)
        footer.setHuggingPriority(.required, for: .vertical)
        let stack = ToolUI.column([ToolUI.heading(L10n.text("代理中的内容")), pane, footer])
        stack.distribution = .fill
        ToolUI.pin(stack, in: view, inset: 10)
        ToolUI.width(pane, in: stack)
        ToolUI.width(footer, in: stack)
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(library)
        observation = changes
        load()
        render()
    }

    private func render() {
        adoptOrReplace.isEnabled = imported != nil && !library.isWorking
        adoptOrReplace.title = namesake == nil ? L10n.text("接管并同步…") : L10n.text("改用资源库版本…")
        open.isHidden = namesake == nil
        copyOnly.isHidden = namesake != nil
        copyOnly.isEnabled = imported != nil && !library.isWorking
        status.stringValue = library.failure ?? (namesake.map { L10n.text("资源库中已有同名的“{value}”。", $0.name) } ?? "")
        if let imported {
            guard form == nil else { return }
            let next = ResourcePreviewController(imported, store: store)
            form = next
            addChild(next)
            let label = ToolUI.label(L10n.text("{0}：{1}", runtimeName, path), secondary: true, lines: 0)
            label.isSelectable = true
            let note = ToolUI.label(notes.map(L10n.diagnostic).joined(separator: "\n"), secondary: true, lines: 0)
            note.isHidden = notes.isEmpty
            let content = ToolUI.column([label, note, next.view])
            content.distribution = .fill
            ToolUI.width(note, in: content)
            ToolUI.width(label, in: content)
            ToolUI.width(next.view, in: content)
            pane.subviews.forEach { $0.removeFromSuperview() }
            ToolUI.pin(content, in: pane)
        } else if let error = library.failure {
            ToolUI.replace(pane, with: ReadFailureView(title: L10n.text("无法读取"), detail: error, retryDisabled: library.isWorking) { [weak self] in self?.load() })
        } else {
            ToolUI.replace(pane, with: ToolUI.label(L10n.text("正在读取…"), secondary: true))
        }
    }

    private func load() {
        let runtime = runtimeID, path = path, kind = kind
        library.run({ try $0.importRuntimeResource(runtimeID: runtime, kind: kind, path: path) }) { [weak self] imported in
            self?.imported = imported.template
            self?.notes = imported.notes
            self?.render()
        }
    }

    private func confirmAction() {
        if let namesake {
            ToolUI.confirm(in: view.window, title: L10n.text("改用资源库的“{value}”？", namesake.name),
                           detail: L10n.text("{value} 中的原生内容将被替换，并由 Velune 保持同步。", runtimeName),
                           action: L10n.text("替换"), destructive: true) { [weak self] in self?.replace(namesake.id) }
        } else if notes.isEmpty {
            ToolUI.confirm(in: view.window, title: L10n.text("接管并同步原生配置"),
                           detail: L10n.text("导入的内容会继续启用于该代理，并按资源库格式重写。"),
                           action: L10n.text("接管并同步")) { [weak self] in self?.adopt() }
        } else {
            ToolUI.confirm(in: view.window, title: L10n.text("加入资源库？"),
                           detail: L10n.text("原生内容将按资源库格式重写。以下内容无法带入：\n{value}", notes.map(L10n.diagnostic).joined(separator: "\n")),
                           action: L10n.text("加入")) { [weak self] in self?.adopt() }
        }
    }

    private func adopt() {
        let runtime = runtimeID, path = path, kind = kind
        library.run({ try $0.adoptRuntimeResource(runtimeID: runtime, kind: kind, path: path) }) { [weak self] receipt in
            self?.library.failure = receipt.reports.compactMap(\.incompleteDetail).first
            self?.navigate(to: receipt.summary.id)
        }
    }

    private func replace(_ id: String) {
        let target = TemplateApplyTarget(runtimeId: runtimeID, overwrite: true)
        library.run({ try $0.applyResourceTemplate(id, targets: [target]) }) { [weak self] reports in
            guard let self else { return }
            if let detail = reports.first?.incompleteDetail { library.failure = detail }
            else if case .conflict = reports.first?.outcome { library.failure = L10n.text("原生内容发生冲突，请刷新后重试。") }
            else { navigate(to: id) }
        }
    }

    private func navigate(to id: String) {
        guard navigator.owner == store.peerID, navigator.selection == .native(runtimeID: runtimeID, path: path) else { return }
        navigator.selection = .resource(id)
    }
}
