import AppKit
import VeluneBindings

@MainActor final class ScheduledTaskOverview: NSViewController {
    enum Action { case edit, run, setEnabled(Bool), handover, delete }

    let task: ScheduledTask
    let availability: ScheduledTaskAvailability?
    let notice: String?
    let busy: Bool
    private let store: DeviceStore
    private let request: (Action) -> Void
    private let pattern = ToolUI.heading(L10n.text("日程"))
    private let summary = ToolUI.label(lines: 0)
    private let later = ToolUI.label(secondary: true, lines: 0)
    private let pauseNotice = ToolUI.label(L10n.text("暂停计划时，已启动的运行会继续。"), secondary: true, lines: 0)
    private let emptyHistory = ToolUI.label(L10n.text("尚未运行"), secondary: true)
    private let runIssue = ToolUI.label(lines: 0)
    private lazy var scheduleDetails = makeScheduleDetails()
    private lazy var historyDetails = DisclosureSectionView(title: L10n.text("最近运行"), content: history.view)
    private var longPrompt: DisclosureSectionView?
    private var directories: DisclosureSectionView?
    private var previewTask: Task<Void, Never>?
    private lazy var history = ScheduledHistoryController(store: store, zone: task.timeZone)

    init(task: ScheduledTask, store: DeviceStore, availability: ScheduledTaskAvailability?, notice: String?,
         busy: Bool, request: @escaping (Action) -> Void) {
        self.task = task
        self.store = store
        self.availability = availability
        self.notice = notice
        self.busy = busy
        self.request = request
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    deinit { previewTask?.cancel() }

    override func loadView() {
        let name = ToolUI.heading(task.name)
        name.toolTip = task.name
        name.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let status = ToolUI.label(task.status.title, secondary: true)
        status.setContentCompressionResistancePriority(.required, for: .horizontal)
        let enable = task.status != .active
        let toggle = action(enable ? L10n.text("启用") : L10n.text("暂停"), .setEnabled(enable), issue: enable ? availability?.enableIssue : nil)
        if !enable {
            toggle.toolTip = pauseNotice.stringValue
            toggle.setAccessibilityHelp(toggle.toolTip)
        }
        let run = action(L10n.text("运行一次"), .run, issue: availability?.runIssue)
        let more = SettingsControls.actionMenu(L10n.text("任务操作"))
        more.isEnabled = !busy
        more.menu?.command(L10n.text("编辑…")) { [request] in request(.edit) }
        more.menu?.divider()
        more.menu?.command(L10n.text("删除…")) { [request] in request(.delete) }
        let heading = ToolUI.row(name, status, NSView(), toggle, run, more)
        addChild(history)
        var rows: [NSView] = [heading]
        if enable { rows.append(ToolUI.label(ScheduledTasksWindowController.schedulingNotice, secondary: true, lines: 0)) }
        for issue in taskIssues { rows.append(ToolUI.label(L10n.diagnostic(issue), secondary: true, lines: 0)) }
        if let notice { rows.append(ToolUI.label(notice, secondary: true, lines: 0)) }
        pauseNotice.isHidden = true
        rows += [pauseNotice, ToolUI.row(pattern, NSView(), ToolUI.label(task.timeZone, secondary: true)), summary]
        let prompt = selectable(task.prompt)
        let title = L10n.text("任务指令")
        if task.prompt.contains(where: \.isNewline) || task.prompt.count > 120 {
            let first = task.prompt.split(whereSeparator: \.isNewline).first.map(String.init)
            let section = DisclosureSectionView(title: title, content: prompt, summary: first)
            section.identify("schedule-prompt")
            longPrompt = section
            rows.append(section)
        } else {
            rows += [ToolUI.heading(title), prompt]
        }
        rows += [ToolUI.heading(L10n.text("执行配置")), executionFields()]
        if let source = task.source {
            rows += [ToolUI.heading(L10n.text("接管进度")),
                     selectable(source.handoverConfirmed ? L10n.text("已确认原宿主停用。启用后仍持续检查来源。") :
                                L10n.text("核对执行配置，在 ChatGPT 暂停原任务并处理在途运行，再确认交接。")),
                     ToolUI.label(L10n.text("来源模型：{value}", source.originalModel ?? L10n.text("原宿主默认")), secondary: true),
                     ToolButton(L10n.text("来源与诊断详情…")) { [weak self] in self?.showSource(L10n.text("任务来源"), source.path + "\n\n" + source.originalMetadata) }]
            if !source.handoverConfirmed { rows.append(action(L10n.text("确认原宿主已暂停…"), .handover)) }
        }
        historyDetails.identify("schedule-history")
        runIssue.isHidden = true
        historyDetails.isHidden = true
        rows += [scheduleDetails, historyDetails, runIssue, emptyHistory]
        let stack = ToolUI.column(rows, spacing: 11)
        for row in rows where !(row is NSButton) { ToolUI.width(row, in: stack) }
        view = ToolUI.scroll(stack, inset: 15)
        updateSummary(nil)
        previewTask = Task { [weak self, store, task] in
            let result = await readSchedulePreview(store: store, rule: task.rrule, zone: task.timeZone)
            guard let self, !Task.isCancelled else { return }
            updateSummary(result)
        }
    }

    func keepExpansion(from previous: ScheduledTaskOverview?) {
        guard let previous, previous.task.id == task.id else { return }
        scheduleDetails.isExpanded = previous.scheduleDetails.isExpanded
        historyDetails.isExpanded = previous.historyDetails.isExpanded
        longPrompt?.isExpanded = previous.longPrompt?.isExpanded == true
        directories?.isExpanded = previous.directories?.isExpanded == true
    }

    private var taskIssues: [String] {
        var seen = Set<String>()
        return [task.issue, availability?.enableIssue, availability?.runIssue].compactMap { $0 }.filter { seen.insert($0).inserted }
    }

    func applyRuns(_ values: [ScheduledRun]) {
        history.apply(values)
        emptyHistory.isHidden = !values.isEmpty
        historyDetails.isHidden = values.isEmpty
        pauseNotice.isHidden = task.status != .active || !values.contains { $0.phase == .running || $0.phase == .dispatching }
        runIssue.isHidden = true
        // Each directory gets a separate run for the same trigger. A completed
        // sibling must not obscure a failure when history is collapsed.
        guard let due = values.map(\.dueAtUnixMs).max() else { return }
        let latest = values.filter { $0.dueAtUnixMs == due }
        let date = scheduleDate(due, zone: task.timeZone)
        if latest.count == 1 {
            historyDetails.summary = L10n.text("{0}（{1}）", latest[0].phase.title, date)
        } else {
            let groups = Dictionary(grouping: latest, by: \.phase)
            let order: [ScheduledRunPhase] = [.failed, .outcomeUnknown, .skipped, .running, .dispatching, .waiting, .completed]
            let states = order.compactMap { phase in
                groups[phase].map { L10n.text("{0} {1}", phase.title, $0.count) }
            }
            historyDetails.summary = L10n.text("{0}（{1}）", states.joined(separator: L10n.text("，")), date)
        }
        let visible = Set(taskIssues)
        for run in latest where [.failed, .outcomeUnknown, .skipped].contains(run.phase) {
            guard let detail = run.detail, !detail.isEmpty, !visible.contains(detail) else { continue }
            let issue = L10n.diagnostic(detail)
            if latest.count > 1, let path = run.cwd {
                runIssue.stringValue = L10n.text("{0}：{1}", TargetPathDisplay.path(path), issue)
                runIssue.toolTip = path
            } else {
                runIssue.stringValue = issue
                runIssue.toolTip = nil
            }
            runIssue.isHidden = false
            break
        }
    }

    private func executionFields() -> NSGridView {
        let runtime = store.runtimeInstances.first { $0.id == task.target.runtimeID }
        var fields: [(String, NSView)] = [(L10n.text("代理"), selectable(runtime?.name ?? L10n.text("代理不可用")))]
        let defaultPermission: String
        switch task.target {
        case .newConversation(_, let directories, let tree):
            defaultPermission = L10n.text("代理默认")
            fields.append((L10n.text("会话"), ToolUI.label(tree ? L10n.text("每次新建，使用独立 Git 工作树") : L10n.text("每次新建"))))
            fields.append((L10n.text("工作目录"), directoriesView(directories)))
        case .existingConversation(_, let id):
            defaultPermission = L10n.text("沿用当前")
            let title = store.conversations.first { $0.id == id }?.title ?? L10n.text("已选择的会话")
            fields.append((L10n.text("会话"), ToolUI.row(selectable(title), ToolButton(L10n.text("打开会话")) { [weak store] in store?.showConversation(id) })))
        }
        let model = task.model.map { scheduleModelName($0, store: store) } ?? L10n.text("代理默认")
        let permission = store.runtimeTypes.first { $0.id == runtime?.typeId }?.permissionModes
            .first { $0.id == task.permissionMode }?.localizedLabel ?? task.permissionMode ?? defaultPermission
        if case .newConversation = task.target, task.model == nil, task.permissionMode == nil {
            fields.append((L10n.text("模型与权限"), ToolUI.label(L10n.text("代理默认"))))
        } else {
            fields.append((L10n.text("模型"), selectable(model)))
            fields.append((L10n.text("权限"), selectable(permission)))
        }
        if let effort = task.effort { fields.append((L10n.text("推理强度"), selectable(effort))) }
        fields.append((L10n.text("通知"), ToolUI.label(task.notifyOnlyFailures ? L10n.text("仅失败时") : L10n.text("完成与失败时"))))
        return ToolUI.form(fields)
    }

    private func directoriesView(_ paths: [String]) -> NSView {
        guard !paths.isEmpty else { return ToolUI.label(L10n.text("代理默认")) }
        let value = selectable(paths.joined(separator: "\n"))
        if let path = paths.first, paths.count == 1, TargetPathDisplay.path(path) == path { return value }
        let summary = paths.count > 1 ? L10n.text("{value} 个目录", paths.count) : TargetPathDisplay.path(paths[0])
        let section = DisclosureSectionView(title: summary, content: value)
        section.identify("schedule-directories")
        directories = section
        return section
    }

    private func makeScheduleDetails() -> DisclosureSectionView {
        let rule = selectable(task.rrule)
        rule.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        rule.setAccessibilityLabel(L10n.text("日程规则"))
        let fields = ToolUI.column([later, rule])
        ToolUI.width(later, in: fields)
        ToolUI.width(rule, in: fields)
        let details = DisclosureSectionView(title: L10n.text("日程详情"), content: fields)
        details.identify("schedule-details")
        return details
    }

    private func action(_ title: String, _ action: Action, issue: String? = nil) -> ToolButton {
        let button = ToolButton(title) { [request] in request(action) }
        button.isEnabled = !busy && issue == nil
        button.toolTip = issue.map(L10n.diagnostic)
        return button
    }

    private func selectable(_ text: String) -> NSTextField {
        let label = ToolUI.label(text, lines: 0)
        label.isSelectable = true
        return label
    }

    #if VELUNE_DEV_CHECKS
    func renderForCheck(_ value: SchedulePreview) {
        previewTask?.cancel()
        updateSummary(.success(value))
    }
    #endif

    private func updateSummary(_ value: Result<SchedulePreview, Error>?) {
        var lines: [String] = []
        later.isHidden = true
        if task.status == .active, let next = task.nextRunAtUnixMs {
            lines.append(L10n.text("下次执行：{value}", scheduleDate(next, zone: task.timeZone)))
        }
        switch value {
        case .success(let preview):
            pattern.stringValue = preview.pattern.scheduleTitle
            pattern.toolTip = pattern.stringValue
            let pending = preview.nextAtUnixMs.filter { task.status != .active || $0 != task.nextRunAtUnixMs }
            if preview.nextAtUnixMs.isEmpty { lines.append(L10n.text("此日程已无后续执行时间。")) }
            else if !pending.isEmpty {
                later.stringValue = pending.map { scheduleDate($0, zone: preview.timeZone) }.joined(separator: "\n")
                later.isHidden = false
            }
        case .failure(let error): lines.append(AppProblem.failure(error, source: L10n.text("读取日程")).localizedDetail)
        case nil: lines.append(L10n.text("正在读取日程…"))
        }
        summary.isHidden = lines.isEmpty
        summary.stringValue = lines.joined(separator: "\n")
    }

    private func showSource(_ title: String, _ text: String) {
        ToolUI.sheet(in: view.window, size: NSSize(width: 560, height: 330)) { dismiss in
            let controller = NSViewController()
            let scroll = ToolUI.text(text, monospaced: true).scrollHost()
            let footer = ToolUI.row(NSView(), ToolButton(L10n.text("完成"), key: "\u{1b}", perform: dismiss))
            let stack = ToolUI.column([ToolUI.heading(title), scroll, footer])
            controller.view = NSView()
            ToolUI.pin(stack, in: controller.view, inset: 14)
            ToolUI.width(scroll, in: stack)
            ToolUI.width(footer, in: stack)
            return controller
        }
    }
}
