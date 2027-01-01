import AppKit
import VeluneBindings

@MainActor final class ModelTemplatesController: NSViewController {
    private let store: DeviceStore
    private let close: () -> Void
    private let list = AnalyticsTable([.init(L10n.text("模板"), 190), .init(L10n.text("模型 ID"), 180)], label: L10n.text("模型模板"))
    private var templates: [ModelTemplate] = []
    private lazy var observation = ToolObservation { [weak self] in self?.update() }
    private lazy var edit = ToolButton(L10n.text("编辑…")) { [weak self] in
        guard let self, let selected else { return }
        open(selected)
    }
    private lazy var remove = ToolButton("") { [weak self] in self?.deleteTemplate() }

    init(store: DeviceStore, dismiss: @escaping () -> Void) {
        self.store = store
        close = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        let add = ToolButton("") { [weak self] in self?.open(ModelTemplate(id: "", name: "", suggestedProviderModelId: "")) }
        add.setAccessibilityLabel(L10n.text("添加模板"))
        remove.setAccessibilityLabel(L10n.text("删除模板"))
        let catalog = ToolButton(L10n.text("从公开目录添加…")) { [weak self] in self?.showCatalog() }
        let done = ToolButton(L10n.text("完成"), key: "\u{1b}") { [weak self] in self?.close() }
        list.open = { [weak self] index in
            guard let self, templates.indices.contains(index) else { return }
            open(templates[index])
        }
        list.selectionChanged = { [weak self] in self?.updateActions() }
        view = ProviderSettingsLayout.page(list.scroll, header: ToolUI.heading(L10n.text("模型模板")),
            footer: ToolUI.row(SettingsControls.listActions(add: add, remove: remove), catalog, NSView(), edit, done))
        observation.watch(store)
        update()
    }

    private var selected: ModelTemplate? {
        templates.indices.contains(list.table.selectedRow) ? templates[list.table.selectedRow] : nil
    }

    private func update() {
        if templates != store.modelTemplates {
            templates = store.modelTemplates
            list.update(templates.map { [$0.name, $0.suggestedProviderModelId] }, ids: templates.map(\.id))
        }
        updateActions()
    }

    private func updateActions() {
        ProviderSettingsLayout.disabled(edit, when: selected == nil ? L10n.text("请选择模板。") : nil)
        ProviderSettingsLayout.disabled(remove, when: selected == nil ? L10n.text("请选择模板。") : store.isUpdatingTemplates ? L10n.text("正在读取配置。") : nil)
    }

    private func open(_ template: ModelTemplate) {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 500, height: 460)) { dismiss in
            ModelTemplateEditorController(store: self.store, template: template, dismiss: dismiss)
        }
    }

    private func showCatalog() {
        SettingsControls.sheet(in: view.window, size: NSSize(width: 650, height: 490)) { dismiss in
            ModelTemplatePickerController(store: self.store, mode: .library, dismiss: dismiss)
        }
    }

    private func deleteTemplate() {
        guard let selected else { return }
        ToolUI.confirm(in: view.window, title: L10n.text("删除模型模板？"),
            detail: L10n.text("删除「{value}」。从此模板创建的模型保留。", selected.name),
            action: L10n.text("删除"), destructive: true) { [weak self] in self?.store.deleteTemplate(selected.id) }
    }
}

@MainActor final class ModelTemplateEditorController: NSViewController {
    private let store: DeviceStore
    private let template: ModelTemplate
    private let close: () -> Void
    private var name: String
    private var draft: ProviderModelDraft
    private lazy var observation = ToolObservation { [weak self] in self?.updateSave() }
    private let saveFailure = ToolUI.label(secondary: true, lines: 0)
    private let saveFeedback = ReloadFeedback()
    private lazy var save = ToolButton(L10n.text("保存")) { [weak self] in self?.commit() }

    init(store: DeviceStore, template: ModelTemplate, dismiss: @escaping () -> Void) {
        self.store = store
        self.template = template
        close = dismiss
        name = template.name
        draft = ProviderModelDraft(template.model)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        let form = SettingsFormView(grouped: true)
        form.row(L10n.text("模板名称"), ProviderSettingsLayout.field(L10n.text("模板名称"), name) { [weak self] name in
            self?.name = name
            self?.updateSave()
        })
        let initial = draft
        appendProviderModelFields(to: form, draft: draft, showsParameters: false, read: { [weak self] in self?.draft ?? initial },
            update: { [weak self] draft in self?.draft = draft; self?.updateSave() })
        saveFailure.isHidden = true
        form.add(saveFailure)
        save.observeFeedback(saveFeedback)
        view = ProviderSettingsLayout.page(SettingsControls.scroll(form, inset: 6), header: ToolUI.heading(L10n.text("编辑模型模板")),
            footer: ProviderSettingsLayout.actions(save) { [weak self] in self?.close() })
        observation.watch(store)
        updateSave()
    }

    private func updateSave() {
        let reason = store.isUpdatingTemplates ? L10n.text("正在读取配置。") :
            name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? L10n.text("请输入模板名称。") : !draft.valid ? L10n.text("请填写有效的模型配置。") : nil
        ProviderSettingsLayout.disabled(save, when: reason)
    }

    private func commit() {
        guard save.isEnabled else { return }
        saveFailure.isHidden = true
        saveFeedback.begin()
        let model = draft.definition
        store.saveTemplate(ModelTemplate(id: template.id, name: name, suggestedProviderModelId: model.providerModelId,
            nickname: model.nickname, icon: model.icon, contextWindow: model.contextWindow, maxOutputTokens: model.maxOutputTokens,
            reasoningLevels: model.reasoningLevels), onFailure: { [weak self] error in
            guard let self else { return }
            saveFailure.stringValue = AppProblem.failure(error, source: "保存模型模板").localizedDetail
            saveFailure.isHidden = false
            saveFeedback.finish(succeeded: false)
        }) { [weak self] in self?.close() }
    }
}
