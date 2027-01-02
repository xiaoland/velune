import AppKit
import VeluneBindings

@MainActor
final class RuntimeCommandController: EnvironmentSheetController {
    private struct Scope {
        let workspace: LogicalWorkspace
        let projection: WorkspaceProjection
    }

    let store: DeviceStore
    let target: RuntimeCommandTarget
    private let scopes: [Scope]
    private var projectionID: String?
    private var rootPath: String?
    private var draft = RuntimeCommandDraft()
    private(set) var running = false
    private(set) var result: WorkspaceCommandResult?
    private var error: String?
    private weak var runButton: NSButton?

    init(store: DeviceStore, target: RuntimeCommandTarget, workspaces: [LogicalWorkspace],
         projection: WorkspaceProjection? = nil) {
        self.store = store
        self.target = target
        self.projectionID = projection?.projectionId
        self.rootPath = projection?.roots.first?.runtimePath
        scopes = workspaces.flatMap { workspace in
            workspace.projections.filter {
                $0.runtimeId == target.runtimeID && $0.runtimeAvailable && !$0.roots.isEmpty
            }.map { Scope(workspace: workspace, projection: $0) }
        }
        super.init(size: NSSize(width: 620, height: 575))
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        rebuild()
    }

    private var scope: Scope? { scopes.first { $0.projection.projectionId == projectionID } }

    private var roots: [String] {
        var seen = Set<String>()
        return scope?.projection.roots.map(\.runtimePath).filter { seen.insert($0).inserted } ?? []
    }

    private var selectedRoot: String? { roots.first { $0 == rootPath } ?? roots.first }

    var request: WorkspaceCommandRequest? {
        draft.request(runtimeID: target.runtimeID, workspaceID: scope?.workspace.id, projectionPath: selectedRoot)
    }

    private func rebuild() {
        let form = SettingsFormView(grouped: true)
        form.section(target.name, trailing: SettingsControls.label(target.lifecycle.workspaceTitle, secondary: true))
        if !scopes.isEmpty {
            let options = scopes.map { item in
                let siblings = scopes.filter { $0.workspace.id == item.workspace.id }.count > 1
                return siblings ? L10n.text("{0}（{1}）", item.workspace.name, item.projection.roots.first?.runtimePath ?? "") : item.workspace.name
            }
            let selected = scopes.firstIndex { $0.projection.projectionId == projectionID }.map { $0 + 1 } ?? 0
            form.choice(L10n.text("跨环境工作区"), [L10n.text("指定工作目录")] + options, selected: selected) { [weak self] index in
                guard let self else { return }
                projectionID = index == 0 ? nil : scopes[index - 1].projection.projectionId
                rootPath = nil
                rebuild()
            }.isEnabled = !running
        }
        if roots.count > 1 {
            let paths = roots
            form.choice(L10n.text("工作目录"), paths, selected: paths.firstIndex { $0 == selectedRoot } ?? 0) { [weak self] in
                self?.rootPath = paths[$0]
            }.isEnabled = !running
        } else if let selectedRoot {
            form.value(L10n.text("工作目录"), selectedRoot)
        } else {
            input(in: form, L10n.text("工作目录"), \.path, prompt: L10n.text("运行环境中的绝对路径"))
        }
        if scope?.projection.readOnly == true { form.note(L10n.text("此投影标记为只读。命令仍按运行环境的权限执行。")) }
        if let error { form.warning(error) }
        if let result { addResult(result, to: form) }
        form.section(L10n.text("命令"))
        if !draft.arguments.isEmpty { form.note(L10n.text("每行一个参数，保留空格与引号。")) }
        input(in: form, L10n.text("可执行程序"), \.program, prompt: L10n.text("例如 /usr/bin/git"), id: "runtime-command-program")
        input(in: form, L10n.text("超时（秒）"), \.timeout, prompt: "60")
        for (index, argument) in draft.arguments.enumerated() {
            let field = SettingsControls.field(L10n.text("参数 {value}", index + 1), value: argument.value, prompt: L10n.text("空值会作为一个参数传入")) {
                [weak self] value in
                guard let self, let index = draft.arguments.firstIndex(where: { $0.id == argument.id }) else { return }
                draft.arguments[index].value = value
                updateRun()
            }
            field.setAccessibilityIdentifier("runtime-command-argument-\(index)")
            field.isEnabled = !running
            let remove = environmentButton(L10n.text("移除"), enabled: !running) { [weak self] in
                guard let self else { return }
                draft.arguments.removeAll { $0.id == argument.id }
                rebuild()
            }
            form.row(L10n.text("参数 {value}", index + 1), environmentActions([field, remove]))
        }
        form.add(environmentButton(L10n.text("添加参数"), id: "runtime-command-add-argument", enabled: !running) { [weak self] in
            guard let self else { return }
            draft.arguments.append(.init())
            rebuild()
        })
        let run = environmentButton(L10n.text("运行"), id: "runtime-command-run") { [weak self] in self?.run() }
        runButton = run
        updateRun()
        render(title: L10n.text("运行命令"), form: form,
               leading: running ? SettingsControls.label(L10n.text("正在运行…"), secondary: true) : nil,
               footer: [cancel(result != nil || error != nil ? L10n.text("关闭") : L10n.text("取消"), enabled: !running), run])
    }

    private func updateRun() { runButton?.isEnabled = request != nil && !running }

    private func input(in form: SettingsFormView, _ title: String, _ path: WritableKeyPath<RuntimeCommandDraft, String>,
                       prompt: String, id: String? = nil) {
        form.input(title, draft[keyPath: path], prompt: prompt, id: id) { [weak self] value in
            self?.draft[keyPath: path] = value
            self?.updateRun()
        }.isEnabled = !running
    }

    private func addResult(_ result: WorkspaceCommandResult, to form: SettingsFormView) {
        form.section(L10n.text("执行结果"))
        form.value(L10n.text("退出状态"), result.timedOut ? L10n.text("已超时") : L10n.text("退出码 {value}", result.exitCode))
        let duration = result.durationMs < 1_000 ? "\(result.durationMs) ms"
            : "\((Double(result.durationMs) / 1_000).formatted(.number.precision(.fractionLength(0...2)))) s"
        form.value(L10n.text("耗时"), duration)
        form.value(L10n.text("解析目录"), result.resolvedCwd)
        if result.truncated { form.warning(L10n.text("输出已截断，仅显示保留的内容。")) }
        form.multiline(L10n.text("标准输出"), result.stdout, id: "runtime-command-stdout", editable: false)
        form.multiline(L10n.text("标准错误"), result.stderr, id: "runtime-command-stderr", editable: false)
    }

    private func run() {
        guard let request, !running else { return }
        running = true
        error = nil
        result = nil
        rebuild()
        Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do { result = try await store.runRuntimeCommand(request: request) }
            catch { self.error = store.recordProblem(error, source: "runRuntimeCommand", work: problemWork)?.localizedDetail }
            running = false
            rebuild()
        }
    }
}
