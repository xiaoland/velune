import AppKit
import VeluneBindings

@MainActor final class ResourceDriftController: NSViewController {
    private let library: ResourceLibraryModel
    private let runtime: RuntimeInstance
    private let resourceID: String
    private let name: String
    private let canTake: Bool
    private let dismiss: () -> Void
    private let resolve: (ResourceBindingResolution) -> Void
    private var files: [ResourceDriftFile]?
    private var selected = 0
    private let pane = NSView()
    private var observation: ToolObservation?
    private lazy var picker = ToolPicker([], selected: -1) { [weak self] in self?.selected = $0; self?.render() }

    init(library: ResourceLibraryModel, runtime: RuntimeInstance, resourceID: String, name: String,
         canTake: Bool, dismiss: @escaping () -> Void, resolve: @escaping (ResourceBindingResolution) -> Void) {
        self.library = library
        self.runtime = runtime
        self.resourceID = resourceID
        self.name = name
        self.canTake = canTake
        self.dismiss = dismiss
        self.resolve = resolve
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let take = action(L10n.text("用原生内容更新资源库…"), .takeNative)
        take.isEnabled = canTake
        take.toolTip = canTake ? nil : L10n.text("请先保存或还原修改。")
        let footer = ToolUI.row(action(L10n.text("保留原生内容并停止同步"), .unmanage), take, NSView(),
                                ToolButton(L10n.text("取消"), key: "\u{1b}", perform: dismiss),
                                action(L10n.text("用资源库覆盖"), .overwrite))
        let label = ToolUI.label(L10n.text("− 当前原生内容     + 覆盖后（资源库）"), secondary: true)
        let stack = ToolUI.column([ToolUI.heading(L10n.text("“{0}”在 {1} 中的改动", name, runtime.name)), picker, label, pane, footer])
        ToolUI.pin(stack, in: view, inset: 15)
        ToolUI.width(pane, in: stack)
        ToolUI.width(footer, in: stack)
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(library)
        observation = changes
        load()
        render()
    }

    private func action(_ title: String, _ resolution: ResourceBindingResolution) -> ToolButton {
        ToolButton(title) { [dismiss, resolve] in dismiss(); resolve(resolution) }
    }

    private func load() {
        let runtimeID = runtime.id, id = resourceID
        library.run({ try $0.resourceDrift(runtimeID: runtimeID, templateID: id) }) { [weak self] files in
            self?.files = files
            self?.render()
        }
    }

    private func render() {
        picker.isHidden = files?.isEmpty != false
        picker.replace(files?.map(\.path) ?? [], selected: selected)
        if let files, files.indices.contains(selected) {
            let file = files[selected]
            if file.binary {
                ToolUI.replace(pane, with: ToolUI.label(L10n.text("二进制文件，无法逐行比较。"), secondary: true))
            } else {
                ToolUI.replace(pane, with: ResourceTextDiffView(native: file.native, library: file.library))
            }
        } else if let error = library.failure {
            ToolUI.replace(pane, with: ReadFailureView(title: L10n.text("无法读取资源差异"), detail: error, retryDisabled: library.isWorking) { [weak self] in self?.load() })
        } else {
            ToolUI.replace(pane, with: ToolUI.label(files == nil ? L10n.text("正在读取差异…") : L10n.text("没有差异。"), secondary: true))
        }
    }
}
