import AppKit
import VeluneBindings

@MainActor final class ProviderCreationController: NSViewController {
    private let store: DeviceStore
    private let close: () -> Void
    private let showProvider: (String) -> Void
    private let checkConnection: ProviderCreationFlow.CheckConnection?
    private let list = ToolTable(label: L10n.text("提供商模板"), sidebar: true)
    private let detail = NSView()
    private var next: ToolButton?
    private var child: NSViewController?
    private var chooser: NSView?
    private var templates: [String: ProviderTemplate] = [:]
    private var drafts: [String: ProviderEditorSessionController] = [:]
    private static let importChoice = "runtime-import"

    init(store: DeviceStore, dismiss: @escaping () -> Void, checkConnection: ProviderCreationFlow.CheckConnection? = nil,
         showProvider: @escaping (String) -> Void = { _ in }) {
        self.store = store
        close = dismiss
        self.showProvider = showProvider
        self.checkConnection = checkConnection
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        let supplied = store.providerTemplates
        templates = Dictionary(uniqueKeysWithValues: supplied.map { ($0.id, $0) })
        var rows: [ToolTable.Row] = []
        for kind in [ProviderTemplateKind.subscription, .api] {
            let group = supplied.filter { $0.kind == kind }
            guard !group.isEmpty else { continue }
            let subscription = kind == .subscription
            rows.append(.init(id: subscription ? "group-subscription" : "group-api",
                              title: subscription ? L10n.text("订阅") : "API", group: true))
            for template in group {
                rows.append(.init(id: template.id, title: L10n.text(template.name), detail: L10n.text(template.summary),
                                  symbol: subscription ? "person.crop.circle" : "key"))
            }
        }
        if !store.providerImportTypes.isEmpty {
            rows.append(.init(id: "group-import", title: L10n.text("导入"), group: true))
            rows.append(.init(id: Self.importChoice, title: L10n.text("从代理导入"), symbol: "square.and.arrow.down"))
        }
        list.returnActivates = true
        list.detailLines = 2
        list.rowHeight = 52
        list.setAccessibilityIdentifier("provider-creation-presets")
        list.activate = { [weak self] in self?.proceed($0) }
        list.selectionChanged = { [weak self] in self?.showDetail() }
        let button = ToolButton(L10n.text("继续")) { [weak self] in self?.proceed(self?.list.selection.first) }
        next = button
        let split = ToolUI.split(left: list.scrollHost(), right: detail, leftWidth: 286, leftMinimum: 241, rightMinimum: 300)
        addChild(split)
        let page = ProviderSettingsLayout.page(split.view, header: ToolUI.heading(L10n.text("选择提供商预设")),
            footer: ProviderSettingsLayout.actions(button) { [weak self] in self?.close() })
        chooser = page
        view = NSView()
        ToolUI.pin(page, in: view)
        list.apply(rows, selection: rows.first(where: { !$0.group }).map { [$0.id] } ?? [])
        showDetail()
    }

    private func showDetail() {
        let form = SettingsFormView()
        let id = list.selection.first
        next?.isEnabled = id != nil
        if let template = id.flatMap({ templates[$0] }) {
            form.section(L10n.text(template.name))
            form.note(L10n.text(template.summary))
            if let disclosure = template.disclosure {
                if disclosure.title == template.name { form.note(L10n.text(disclosure.detail)) }
                else { ProviderSettingsLayout.disclosure(disclosure, in: form) }
            }
            if template.kind == .subscription {
                form.note(L10n.text("一个提供商关联一个订阅账户。聚合多个账户时分别添加，再在“模型路由”中组合。"))
            }
        } else if id == Self.importChoice {
            form.section(L10n.text("从代理导入"))
            form.note(L10n.text("沿用代理已配置的提供商、模型与认证来源。"))
        }
        ProviderSettingsLayout.replace(detail, with: form)
    }

    private func proceed(_ id: String?) {
        guard let id else { return }
        let next: NSViewController
        if let template = templates[id] {
            if let session = drafts[id] { next = session }
            else {
                let flow = ProviderCreationFlow(back: { [weak self] in self?.restoreChooser() }, showProvider: showProvider,
                                                checkConnection: checkConnection)
                let session = ProviderEditorSessionController(store: store, provider: nil, template: template, creation: flow, dismiss: close)
                drafts[id] = session
                next = session
            }
        } else if id == Self.importChoice {
            next = ProviderImportController(store: store, dismiss: close, back: { [weak self] in self?.restoreChooser() })
        } else { return }
        child = next
        addChild(next)
        chooser?.removeFromSuperview()
        ToolUI.pin(next.view, in: view)
    }

    private func restoreChooser() {
        guard let chooser, let child else { return }
        child.view.removeFromSuperview()
        child.removeFromParent()
        self.child = nil
        ToolUI.pin(chooser, in: view)
        view.window?.makeFirstResponder(list)
    }
}
