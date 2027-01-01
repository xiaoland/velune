import AppKit
import VeluneBindings

@MainActor final class ResourceFormController: NSViewController {
    private var draft: TemplateDraft
    private let editable: Bool
    private let skillNames: [String]
    private let models: [(key: String, name: String)]
    private let changed: (TemplateDraft) -> Void
    private let invalidJSON: String?
    private let jsonChanged: (String?) -> Void
    private let modelPane = NSView()

    init(draft: TemplateDraft, editable: Bool, skillNames: [String], models: [(key: String, name: String)],
         invalidJSON: String? = nil, jsonChanged: @escaping (String?) -> Void = { _ in },
         changed: @escaping (TemplateDraft) -> Void = { _ in }) {
        self.draft = draft
        self.editable = editable
        self.skillNames = skillNames
        self.models = models
        self.invalidJSON = invalidJSON
        self.jsonChanged = jsonChanged
        self.changed = changed
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        if draft.id == veluneMCPResourceID {
            let intro = ToolUI.label(L10n.text("用于从终端等处启动的代理。保持 Velune 运行，启用后新开会话。"), lines: 0)
            let scope = ToolUI.label(L10n.text("可访问本机及配对设备的会话和配置。Velune 启动的会话已连接。"), secondary: true, lines: 0)
            let stack = ToolUI.column([ToolUI.heading("Velune MCP"), intro, scope])
            for label in [intro, scope] { ToolUI.width(label, in: stack) }
            view = stack
            return
        }
        let name = ToolField.resource(draft.name) { [weak self] value in
            guard let self else { return }
            draft.name = value
            changed(draft)
        }
        name.isEditable = editable
        let nameLabel = draft.kind == .userInstructions ? L10n.text("标题") : L10n.text("名称")
        name.setAccessibilityLabel(nameLabel)
        var rows: [NSView] = []
        if draft.kind != .userInstructions {
            if draft.id.isEmpty { rows.append(ToolUI.heading(draft.kind.templateTitle)) }
            if ![.hooks, .pathRules, .commands].contains(draft.kind) { rows.append(ToolUI.form([(nameLabel, name)])) }
        }
        switch draft.kind {
        case .userInstructions:
            SettingsControls.inlineField(name)
            name.alignment = .left
            name.placeholderString = nameLabel
            name.font = .systemFont(ofSize: 18, weight: .semibold)
            rows = [name, instructionBody()]
        case .pathRules:
            rows += [ToolUI.form([(nameLabel, name), entry(L10n.text("文件匹配模式"), \.pattern, placeholder: "src/**/*.ts")]),
                     ToolUI.heading(L10n.text("指令")), bodyEditor(L10n.text("指令"))]
        case .outputStyles:
            rows += [ToolUI.heading(L10n.text("输出风格")), bodyEditor(L10n.text("输出风格"))]
        case .commandPolicies:
            rows += [ToolUI.heading("Codex .rules"), bodyEditor("Codex .rules"),
                     ToolUI.label(L10n.text("规则可以允许命令免审批执行，请先审阅。"), secondary: true, lines: 0)]
        case .hooks:
            let matcher = ToolField.resource(draft.hookMatcher, placeholder: L10n.text("可选，正则表达式")) { [weak self] value in
                guard let self else { return }
                draft.hookMatcher = value
                changed(draft)
            }
            matcher.isEditable = editable
            matcher.isEnabled = resourceHookUsesMatcher(event: draft.hookEvent)
            let events = resourceHookEvents()
            let picker = ToolPicker(events, selected: events.firstIndex(of: draft.hookEvent) ?? 0) { [weak self] index in
                guard let self else { return }
                draft.hookEvent = events[index]
                matcher.isEnabled = resourceHookUsesMatcher(event: draft.hookEvent)
                changed(draft)
            }
            picker.isEnabled = editable
            let timeout = ToolField.resource(draft.timeout, placeholder: L10n.text("可选")) { [weak self] value in
                guard let self else { return }
                draft.timeout = value
                changed(draft)
            }
            timeout.isEditable = editable
            rows += [ToolUI.form([(nameLabel, name), (L10n.text("触发事件"), picker), (L10n.text("匹配工具名"), matcher),
                                  (L10n.text("超时（秒）"), timeout)]),
                     ToolUI.heading(L10n.text("自动执行的命令")), bodyEditor(L10n.text("自动执行的命令")),
                     ToolUI.label(L10n.text("启用后，代理可自动执行命令。Codex 需要先在 /hooks 中确认信任。"), secondary: true, lines: 0)]
        case .commands:
            rows += [ToolUI.form([(nameLabel, name), entry(L10n.text("描述"), \.description),
                                 entry(L10n.text("参数提示"), \.argumentHint, placeholder: L10n.text("例如 [文件]，可选"))]),
                     ToolUI.heading(L10n.text("命令内容")), bodyEditor(L10n.text("命令内容"))]
        case .nativeAgentDefinitions:
            rows += [ToolUI.form([(L10n.text("描述"), descriptionEditor())]),
                     ToolUI.heading(L10n.text("指令")), bodyEditor(L10n.text("指令")), agentOptions()]
        case .mcpServers:
            let form = ResourceMCPForm(draft: draft, editable: editable, invalidJSON: invalidJSON, jsonChanged: jsonChanged) { [weak self] value in
                guard let self else { return }
                var copy = value
                if value.name == self.draft.name || !self.draft.name.isEmpty { copy.name = self.draft.name }
                self.draft = copy
                if name.stringValue != copy.name { name.stringValue = copy.name }
                changed(copy)
            }
            addChild(form)
            rows.append(form.view)
        case .skills:
            let files = SkillFilesController(files: draft.skillFiles, editable: editable) { [weak self] files in
                self?.draft.skillFiles = files
                if let self { changed(draft) }
            }
            addChild(files)
            rows.append(files.view)
        }
        let stack = ToolUI.column(rows, spacing: 8)
        view = stack
        for row in rows { ToolUI.width(row, in: stack) }
    }

    private func field(_ label: String, _ path: WritableKeyPath<TemplateDraft, String>, placeholder: String = "") -> NSView {
        ToolUI.form([entry(label, path, placeholder: placeholder)])
    }

    private func entry(_ label: String, _ path: WritableKeyPath<TemplateDraft, String>, placeholder: String = "") -> (String, NSView) {
        let input = ToolField.resource(draft[keyPath: path], placeholder: placeholder) { [weak self] value in
            guard let self else { return }
            draft[keyPath: path] = value
            changed(draft)
        }
        input.isEditable = editable
        input.setAccessibilityLabel(label)
        return (label, input)
    }

    private func instructionBody() -> NSView {
        let editor = bodyEditor(L10n.text("用户指令"))
        let font = NSFont.systemFont(ofSize: NSFont.systemFontSize)
        editor.text.font = font
        editor.text.typingAttributes[.font] = font
        editor.text.placeholder = L10n.text("用户指令")
        editor.text.toolTip = L10n.text("每个代理可以启用一份用户指令。")
        editor.text.setAccessibilityHelp(editor.text.toolTip)
        return editor
    }

    private func bodyEditor(_ label: String) -> ResourceTextEditor {
        let editor = ResourceTextEditor(draft.body, editable: editable) { [weak self] text in
            guard let self else { return }
            draft.body = text
            changed(draft)
        }
        editor.text.setAccessibilityLabel(label)
        editor.heightAnchor.constraint(greaterThanOrEqualToConstant: 200).isActive = true
        return editor
    }

    private func descriptionEditor() -> ResourceTextEditor {
        let editor = ResourceTextEditor(draft.description, editable: editable) { [weak self] text in
            guard let self else { return }
            draft.description = text
            changed(draft)
        }
        editor.text.setAccessibilityLabel(L10n.text("描述"))
        editor.heightAnchor.constraint(equalToConstant: 48).isActive = true
        return editor
    }

    private func renderModel() {
        var options: [(String, TemplateDraft.ModelSource, String)] = [(L10n.text("沿用父会话"), .inherit, ""), (L10n.text("原生模型 ID"), .native, "")]
        options += models.map { ($0.name, .velune, $0.key) }
        if missingModel {
            options.append((L10n.text("已删除的模型"), .velune, draft.veluneModel))
        }
        let choices = options
        let selected = choices.firstIndex { $0.1 == draft.modelSource && ($0.1 != .velune || $0.2 == draft.veluneModel) } ?? 0
        let picker = ToolPicker(choices.map(\.0), selected: selected) { [weak self] index in
            guard let self else { return }
            draft.modelSource = choices[index].1
            if draft.modelSource == .velune { draft.veluneModel = choices[index].2 }
            changed(draft)
            renderModel()
        }
        picker.isEnabled = editable
        picker.setAccessibilityLabel(L10n.text("模型"))
        var rows = [ToolUI.form([(L10n.text("模型"), picker)]) as NSView]
        if draft.modelSource == .native { rows.append(field(L10n.text("模型 ID"), \.model)) }
        if draft.modelSource == .velune {
            rows.append(ToolUI.label(L10n.text("此模型用于经 Velune 网关执行的轮次。"), secondary: true, lines: 2))
        }
        let stack = ToolUI.column(rows)
        for row in rows { ToolUI.width(row, in: stack) }
        modelPane.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(stack, in: modelPane)
    }

    private func effort() -> NSView {
        var values = ["", "none", "minimal", "low", "medium", "high", "xhigh", "max"]
        if !values.contains(draft.effort) { values.append(draft.effort) }
        let choices = values
        let picker = ToolPicker(choices.map { $0.isEmpty ? L10n.text("不指定") : $0 }, selected: choices.firstIndex(of: draft.effort) ?? 0) { [weak self] index in
            guard let self else { return }
            draft.effort = choices[index]
            changed(draft)
        }
        picker.isEnabled = editable
        picker.setAccessibilityLabel(L10n.text("推理强度"))
        return ToolUI.form([(L10n.text("推理强度"), picker)])
    }

    private func agentOptions() -> NSView {
        renderModel()
        let rows = [modelPane, effort(), field(L10n.text("工具"), \.tools, placeholder: L10n.text("以逗号分隔，可选")),
                    ToolUI.heading(L10n.text("技能")), skills()]
        let content = ToolUI.column(rows)
        for row in rows { ToolUI.width(row, in: content) }
        let section = DisclosureSectionView(title: L10n.text("模型、工具与技能"), content: content,
                                            expanded: missingModel || missingSkills, summary: agentSummary)
        section.identify("resource-agent-options")
        section.onChange = { [weak self, weak section] expanded in
            if !expanded { section?.summary = self?.agentSummary }
        }
        return section
    }

    private func skills() -> NSView {
        let items = skillNames + draft.skills.filter { !skillNames.contains($0) }.sorted()
        guard !items.isEmpty else { return ToolUI.label(L10n.text("资源库中还没有技能"), secondary: true) }
        let toggles = items.map { item in
            let label = skillNames.contains(item) ? item : L10n.text("{value}（不在资源库中）", item)
            let button = ToolToggle(label, checked: draft.skills.contains(item)) { [weak self] value in
                guard let self else { return }
                if value { draft.skills.append(item) } else { draft.skills.removeAll { $0 == item } }
                changed(draft)
            }
            button.isEnabled = editable
            return button
        }
        return ToolUI.column(toggles)
    }

    private var missingModel: Bool {
        draft.modelSource == .velune && !models.contains { $0.key == draft.veluneModel }
    }

    private var missingSkills: Bool { draft.skills.contains { !skillNames.contains($0) } }

    private var agentSummary: String {
        if missingModel { return L10n.text("已删除的模型") }
        if missingSkills { return L10n.text("有技能不在资源库中") }
        var values: [String] = []
        switch draft.modelSource {
        case .inherit: break
        case .native: values.append(draft.model)
        case .velune: values.append(models.first { $0.key == draft.veluneModel }?.name ?? "")
        }
        values += [draft.effort, draft.tools.components(separatedBy: .newlines).joined(separator: ", ")]
        if !draft.skills.isEmpty {
            values.append(draft.skills.count == 1 ? draft.skills[0] : L10n.text("{value} 个技能", draft.skills.count))
        }
        return values.filter { !$0.isEmpty }.joined(separator: L10n.text("，"))
    }
}
