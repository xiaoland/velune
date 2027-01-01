import AppKit
import VeluneBindings

/// A source is read-only. Keep the document in one viewport, including when a
/// skill has several files. Structured settings retain their native controls
/// (in particular, the MCP form masks credentials).
@MainActor final class ResourcePreviewController: NSViewController {
    let item: ResourceTemplate
    private let store: DeviceStore
    private let initialPath: String?
    private var skill: SkillFilesController?
    var filePath: String? { skill?.filePath }

    init(_ item: ResourceTemplate, store: DeviceStore, filePath: String? = nil) {
        self.item = item
        self.store = store
        self.initialPath = filePath
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let draft = TemplateDraft(item)
        switch item.content {
        case .skill:
            let files = SkillFilesController(files: draft.skillFiles, editable: false, filePath: initialPath)
            addChild(files)
            skill = files
            ToolUI.pin(files.view, in: view)
        case .mcp, .hook, .commandPolicy:
            let form = ResourceFormController(draft: draft, editable: false, skillNames: [], models: store.veluneModelNames)
            addChild(form)
            let scroll = ToolUI.scroll(form.view, inset: 6)
            scroll.autohidesScrollers = true
            ToolUI.pin(scroll, in: view)
        default:
            var lines: [String] = []
            func field(_ label: String, _ value: String) {
                if !value.isEmpty { lines.append(L10n.text("{0}：{1}", label, value)) }
            }
            if !draft.description.isEmpty { lines.append(draft.description) }
            field(L10n.text("参数提示"), draft.argumentHint)
            field(L10n.text("文件匹配模式"), draft.pattern)
            field(L10n.text("模型"), draft.model)
            if !draft.veluneModel.isEmpty {
                field(L10n.text("模型"), store.veluneModelNames.first { $0.key == draft.veluneModel }?.name ?? draft.veluneModel)
            }
            field(L10n.text("推理强度"), draft.effort)
            field(L10n.text("工具"), draft.tools)
            field(L10n.text("技能"), draft.skills.joined(separator: ", "))
            let metadata = lines.isEmpty ? "" : lines.joined(separator: "\n") + "\n\n"
            let editor = ResourceTextEditor(metadata + draft.body, editable: false)
            editor.text.setAccessibilityLabel(item.name)
            ToolUI.pin(editor, in: view)
        }
    }
}
