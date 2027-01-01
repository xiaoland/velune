import AppKit
import VeluneBindings

@MainActor final class ScheduledImportController: NSViewController {
    private let model: ScheduledTasksModel
    private let dismiss: () -> Void
    private let openImported: (String) -> Void
    private var store: DeviceStore { model.store }
    private struct ImportSource: Equatable {
        var directory = ""
        var runtimeID = ""
        var timeZone = TimeZone.current.identifier

        var preview: ScheduledTasksOperation {
            .previewImport(sourceDirectory: directory, runtimeId: runtimeID, timeZone: timeZone)
        }
    }

    private var sourceKey = ImportSource()
    private var preview: [ScheduledTask] = []
    private var issues: [String] = []
    private var imported: [String: String] = [:]
    private var observation: ToolObservation?
    private let table = ToolTable(label: L10n.text("待导入任务"))
    private let detail = ToolUI.text("", monospaced: true)
    private let notice = ToolUI.label(secondary: true, lines: 3)
    private lazy var directoryField = ToolField("", placeholder: L10n.text("Codex HOME 或 automations 目录")) { [weak self] value in
        self?.sourceKey.directory = value
        self?.reset()
    }
    private lazy var previewButton = ToolButton(L10n.text("预览")) { [weak self] in self?.load() }
    private lazy var importButton = ToolButton(L10n.text("导入并保持暂停")) { [weak self] in self?.runImport() }

    private var selection: ScheduledTask? { preview.first { $0.source?.path == table.selection.first } }
    private var current: ScheduledTask? { model.state?.tasks.first { $0.source?.path == table.selection.first } }

    init(model: ScheduledTasksModel, dismiss: @escaping () -> Void, openImported: @escaping (String) -> Void) {
        self.model = model
        self.dismiss = dismiss
        self.openImported = openImported
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let choices = store.runtimeInstances.filter { $0.typeId == .codex166 }
        let picker = ToolPicker([L10n.text("请选择代理")] + choices.map(\.name), selected: 0) { [weak self] index in
            self?.sourceKey.runtimeID = index == 0 ? "" : choices[index - 1].id
            self?.reset()
        }
        let zoneField = ScheduledZoneInput(sourceKey.timeZone) { [weak self] value in
            self?.sourceKey.timeZone = value
            self?.reset()
        }
        let directoryRow = ToolUI.row(directoryField, ToolButton(L10n.text("选择…")) { [weak self] in self?.chooseDirectory() })
        let options = ToolUI.form([(L10n.text("对应代理"), picker), (L10n.text("时区"), zoneField)])
        let header = ToolUI.row(options, previewButton)
        let split = ToolUI.split(left: table.scrollHost(), right: detail.scrollHost(), leftWidth: 210, rightMinimum: 375)
        addChild(split)
        let footer = ToolUI.row(notice, NSView(), ToolButton(L10n.text("关闭"), key: "\u{1b}", perform: dismiss), importButton)
        let stack = ToolUI.column([ToolUI.heading(L10n.text("导入 ChatGPT 本地任务")), directoryRow, header, split.view, footer])
        ToolUI.pin(stack, in: view, inset: 15)
        for row in [directoryRow, header, split.view, footer] { ToolUI.width(row, in: stack) }
        table.selectionChanged = { [weak self] in self?.render() }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        observation = changes
        render()
    }

    private func chooseDirectory() {
        guard let window = view.window, NSApp.activationPolicy() != .prohibited else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.beginSheetModal(for: window) { [weak self] result in
            guard let self, result == .OK, let path = panel.url?.path else { return }
            sourceKey.directory = path
            directoryField.stringValue = path
            reset()
        }
    }

    private func reset() {
        preview = []
        issues = []
        imported = [:]
        model.error = nil
        render()
    }

    private func render() {
        table.apply(preview.compactMap { task in
            guard let source = task.source else { return nil }
            let state = imported[source.path] != nil ? L10n.text("已导入，保持暂停")
                : model.state?.tasks.contains { $0.source?.path == source.path } == true ? L10n.text("已存在，更新需确认") : source.originalStatus
            return .init(id: source.path, title: task.name, detail: state, help: source.path)
        })
        let path = table.selection.first
        let alreadyImported = path.flatMap { imported[$0] } != nil
        previewButton.isEnabled = !model.busy && !sourceKey.runtimeID.isEmpty && !sourceKey.directory.isEmpty
        importButton.isEnabled = !model.busy && selection != nil
        importButton.title = alreadyImported ? L10n.text("查看已导入任务") : current == nil ? L10n.text("导入并保持暂停") : L10n.text("更新并暂停…")
        notice.stringValue = model.error ?? (imported.isEmpty ? "" : L10n.text("已导入 {value} 项，均保持暂停。", imported.count))
        var lines = issues.map(L10n.diagnostic)
        if let selection {
            lines.append(selection.name)
            if let issue = selection.issue { lines.append(L10n.diagnostic(issue)) }
            if let current, !alreadyImported {
                lines += [L10n.text("更新将替换以下配置")] + changes(current, selection)
            } else {
                lines += [selection.prompt, L10n.text("时区：{value}", selection.timeZone) + "\n" + selection.rrule, target(selection)]
            }
            lines += [L10n.text("来源模型：{value}", selection.source?.originalModel ?? L10n.text("原宿主默认")),
                      L10n.text("Velune 使用所选代理的默认模型与权限。")]
        } else {
            lines.append(preview.isEmpty ? L10n.text("选择来源并预览任务。") : L10n.text("选择任务查看导入配置。"))
        }
        let text = lines.joined(separator: "\n\n")
        if detail.string != text { detail.string = text }
    }

    private func load() {
        let key = sourceKey
        model.request(key.preview) { [weak self] state in
            guard let self, key == sourceKey else { return }
            preview = state.importPreview
            issues = state.importIssues
            imported = [:]
            render()
            table.apply(table.rows, selection: preview.first?.source.map { [$0.path] } ?? [])
            render()
        }
    }

    private func runImport() {
        guard let task = selection, let source = task.source else { return }
        if let id = imported[source.path] { dismiss(); openImported(id); return }
        let key = sourceKey
        let perform: (UInt64?) -> Void = { [weak self] revision in
            guard let self, key == sourceKey else { return }
            model.request(.import(sourcePath: source.path, fingerprint: source.fingerprint, runtimeId: key.runtimeID,
                                  timeZone: key.timeZone, expectedRevision: revision)) { [weak self] state in
                guard let self, key == sourceKey else { return }
                imported[source.path] = state.tasks.first { $0.source?.path == source.path }?.id
                render()
            }
        }
        if let current {
            ToolUI.confirm(in: view.window, title: L10n.text("更新此任务并暂停？"),
                           detail: L10n.text("将按预览替换配置，重置原宿主交接。已启动的运行会继续。"),
                           action: L10n.text("替换配置并暂停"), destructive: true) { perform(current.revision) }
        } else {
            perform(nil)
        }
    }

    private func target(_ task: ScheduledTask) -> String {
        switch task.target {
        case .newConversation(_, let paths, let worktree):
            let directories = paths.isEmpty ? L10n.text("代理默认目录") : paths.joined(separator: "\n")
            return worktree ? L10n.text("每个目录新建会话，使用独立工作树：\n{value}", directories) : L10n.text("每个目录新建会话：\n{value}", directories)
        case .existingConversation(_, let id):
            return L10n.text("继续已有会话：{value}", store.conversations.first { $0.id == id }?.title ?? id)
        }
    }
    private func changes(_ old: ScheduledTask, _ new: ScheduledTask) -> [String] {
        var result: [String] = []
        if old.name != new.name { result.append(L10n.text("名称：{0} → {1}", old.name, new.name)) }
        if old.prompt != new.prompt { result.append(L10n.text("指令：{0}\n→ {1}", old.prompt, new.prompt)) }
        if old.rrule != new.rrule || old.timeZone != new.timeZone { result.append(L10n.text("日程：{0}（{1}）\n→ {2}（{3}）", old.rrule, old.timeZone, new.rrule, new.timeZone)) }
        if old.target != new.target { result.append(L10n.text("执行目标：{0}\n→ {1}", target(old), target(new))) }
        result.append(L10n.text("模型：{value} → 执行代理默认（不沿用来源模型）", old.model.map { scheduleModelName($0, store: store) } ?? L10n.text("执行代理默认")))
        if old.effort != new.effort { result.append(L10n.text("推理强度：{0} → {1}", old.effort ?? L10n.text("发送前确定"), new.effort ?? L10n.text("发送前确定"))) }
        if old.permissionMode != new.permissionMode { result.append(L10n.text("权限：{value} → 默认", old.permissionMode ?? L10n.text("默认"))) }
        if old.notifyOnlyFailures != new.notifyOnlyFailures { result.append(L10n.text("通知：{value}", new.notifyOnlyFailures ? L10n.text("仅失败时") : L10n.text("完成与失败时"))) }
        if result.count == 1 { result.append(L10n.text("指令、日程与执行目标未改变。")) }
        return result
    }
}
