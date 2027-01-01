import Combine
import UIKit

@MainActor
final class ConversationInspectorViewController: UIViewController, UICollectionViewDelegate {
    private let controller: WorkspaceController
    private let list = WorkspacePanelList()
    private let fixedPanel: ConversationPanel?
    private let panels = ConversationPanel.allCases
    private lazy var picker = UISegmentedControl(items: panels.map(\.title))
    private let empty = UILabel()
    private let footer = UILabel()
    private var observation: AnyCancellable?
    private var scheduled = false
    private weak var shownModel: ConversationModel?
    private var completedExpanded = false
    private var outlineTail: String?
    private var actions: [String: () -> Void] = [:]
    private var linkedRows: [String: String] = [:]
    private var tasks: BackgroundTasksModel?
    private var taskRead: Task<Void, Never>?
    private var taskObservation: AnyCancellable?
    private var visible = false
    /// Publishes the followed conversation to the dock header from the same snapshot the list is built from.
    var subjectHandler: ((String?, (() -> Void)?) -> Void)?
    private lazy var refreshTasks = UIBarButtonItem(image: UIImage(systemName: "arrow.clockwise"),
                                                    primaryAction: UIAction { [weak self] _ in self?.reloadTasks() })
    private(set) lazy var dockTaskButton: UIButton = {
        let button = ToolHeaderView.button("arrow.clockwise", label: L10n.text("刷新后台任务"))
        button.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            if taskDetail != nil { navigationController?.popViewController(animated: true) }
            else { reloadTasks() }
        }, for: .touchUpInside)
        return button
    }()

    private var taskDetail: BackgroundTaskViewController? { navigationController?.topViewController as? BackgroundTaskViewController }
    var dockTaskActions: [UIAction] { taskDetail?.menuActions() ?? [] }

    private func reloadTasks() {
        guard let tasks else { return }
        Task { await tasks.reload(manual: true) }
    }

    init(controller: WorkspaceController, panel: ConversationPanel? = nil) {
        self.controller = controller
        fixedPanel = panel
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        if fixedPanel == nil {
            navigationItem.largeTitleDisplayMode = .never
            navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak controller] _ in
                controller?.inspectorVisible = false
            })
            picker.accessibilityLabel = L10n.text("会话面板")
            picker.addAction(UIAction { [weak self] _ in
                guard let self else { return }
                controller.inspectorPanel = panels[picker.selectedSegmentIndex]
            }, for: .valueChanged)
        }
        list.delegate = self
        empty.font = .preferredFont(forTextStyle: .subheadline)
        empty.textColor = .secondaryLabel
        empty.textAlignment = .center
        empty.numberOfLines = 0
        list.backgroundView = empty
        footer.font = .preferredFont(forTextStyle: .caption1)
        footer.textColor = .secondaryLabel

        let stack = UIStackView(arrangedSubviews: fixedPanel == nil ? [picker, list, footer] : [list, footer])
        stack.axis = .vertical
        stack.spacing = 8
        stack.layoutMargins = UIEdgeInsets(top: 8, left: 14, bottom: 8, right: 14)
        stack.isLayoutMarginsRelativeArrangement = true
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: area.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            stack.topAnchor.constraint(equalTo: area.topAnchor),
            stack.bottomAnchor.constraint(equalTo: area.bottomAnchor),
        ])
        observation = controller.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }
        refresh()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        visible = true
        refresh()
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        // A pushed task detail still uses the same task model.
        if navigationController?.viewControllers.contains(where: { $0 is BackgroundTaskViewController }) != true {
            visible = false
            stopReadingTasks()
        }
    }

    func setInspectorVisible(_ value: Bool) {
        visible = value
        if value {
            if isViewLoaded { refresh() }
        } else {
            stopReadingTasks()
            navigationController?.popToRootViewController(animated: false)
        }
    }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.refresh()
        }
    }

    private func refresh() {
        let panel = fixedPanel ?? controller.inspectorPanel
        let model = controller.model
        publishSubject(model)
        if shownModel !== model {
            shownModel = model
            completedExpanded = false
            outlineTail = nil
            if navigationController?.topViewController !== self {
                navigationController?.popToRootViewController(animated: false)
            }
        }
        if fixedPanel == nil {
            let selection = panels.firstIndex(of: panel) ?? 0
            if picker.selectedSegmentIndex != selection { picker.selectedSegmentIndex = selection }
            picker.isHidden = controller.usesDocks
            navigationItem.title = controller.usesDocks ? panel.title : L10n.text("检查器")
        }
        if panel != .outline { outlineTail = nil }
        actions.removeAll(keepingCapacity: true)
        linkedRows.removeAll(keepingCapacity: true)
        empty.text = nil
        footer.text = nil
        defer {
            footer.isHidden = footer.text == nil
            if fixedPanel == .tasks {
                updateDockTaskButton()
            } else if fixedPanel == nil {
                let button = tasks == nil ? nil : refreshTasks
                if navigationItem.leftBarButtonItem !== button { navigationItem.leftBarButtonItem = button }
                button?.accessibilityLabel = L10n.text("刷新后台任务")
                button?.isEnabled = tasks?.refreshing == false
            }
        }
        guard visible, fixedPanel != nil || controller.inspectorVisible, let model else {
            stopReadingTasks()
            empty.text = L10n.text("没有打开的会话")
            list.apply([])
            return
        }
        if panel != .tasks {
            stopReadingTasks()
            if navigationController?.topViewController is BackgroundTaskViewController {
                navigationController?.popToRootViewController(animated: false)
            }
        }
        switch panel {
        case .outline: showOutline(model)
        case .agents: showAgents(model)
        case .tasks: showTasks(model)
        }
    }

    private func publishSubject(_ model: ConversationModel?) {
        guard let model else {
            subjectHandler?(nil, nil)
            return
        }
        let lists = controller.lists
        let text = lists.showsMultipleDevices ? L10n.text("{0}（{1}）", model.title, lists.deviceName(model.peer)) : model.title
        subjectHandler?(text) { [weak controller] in
            guard let store = controller?.windowStore else { return }
            store.focus(group: store.layout.focusedGroup.id)
            if let tab = store.focusedTab { store.select(tab: tab.id) }
        }
    }

    private func showOutline(_ model: ConversationModel) {
        let entries = model.snapshot?.transcriptOutline ?? []
        empty.text = entries.isEmpty ? L10n.text("没有用户消息") : nil
        footer.text = entries.isEmpty ? nil : L10n.text("{value} 条用户消息", entries.count)
        list.accessibilityIdentifier = "conversationOutline"
        let rows = entries.map { entry in
            actions[entry.id] = { [weak self, weak model] in
                model?.jump(to: entry.id)
                self?.closeSheet()
            }
            return WorkspacePanelList.Row(id: entry.id, title: model.message(entry.messageId)?.plainText.nonEmpty ?? L10n.text("用户消息"))
        }
        let tail = rows.last?.id
        let scrolls = tail != outlineTail
        outlineTail = tail
        list.apply([.init(id: "outline", rows: rows)]) { [weak self] in
            if scrolls, let tail, let self, outlineTail == tail { list.scrollToEnd(tail) }
        }
    }

    private func showAgents(_ model: ConversationModel) {
        list.accessibilityIdentifier = "linkedAgents"
        let active = controller.browser(for: model)?.active ?? []
        func agent(_ id: String, in section: String, title: String, failed: Bool, detail: String? = nil) -> WorkspacePanelList.Row {
            let key = "\(section):\(id)"
            actions[key] = { [weak self] in self?.open(id, newWindow: false) }
            linkedRows[key] = id
            let activity = active.first { $0.conversationId == id }
            let waiting = activity?.needsAttention == true
            let running = activity.map(Self.isWorking) ?? false
            let status = waiting ? L10n.text("等待回复") : running ? L10n.text("正在运行") : failed ? L10n.text("执行失败") : L10n.text("已结束")
            let symbol = waiting ? "hand.raised.fill" : running ? "arrow.trianglehead.clockwise" : failed ? "exclamationmark.circle" : "checkmark.circle"
            return .init(id: key, title: title.nonEmpty ?? L10n.text("未命名会话"),
                         detail: [detail, status].compactMap { $0 }.joined(separator: "\n"), symbol: symbol,
                         tint: waiting ? .systemOrange : failed ? .systemRed : .secondaryLabel)
        }
        var sections: [WorkspacePanelList.Section] = []
        if let children = model.snapshot?.subAgents, !children.isEmpty {
            let activeIDs = Set(active.filter { $0.needsAttention || Self.isWorking($0) }.map(\.conversationId))
            let finished = children.filter { !activeIDs.contains($0.conversationId) }
            var rows = children.filter { activeIDs.contains($0.conversationId) }.map {
                agent($0.conversationId, in: "child", title: $0.title, failed: $0.failed)
            }
            if !finished.isEmpty {
                actions["completed"] = { [weak self] in
                    self?.completedExpanded.toggle()
                    self?.refresh()
                }
                rows.append(.init(id: "completed", title: L10n.text("已结束（{value}）", finished.count), symbol: completedExpanded ? "chevron.down" : "chevron.right"))
                if completedExpanded {
                    rows += finished.map { agent($0.conversationId, in: "child", title: $0.title, failed: $0.failed) }
                }
            }
            sections.append(.init(id: "children", title: L10n.text("子代理"), rows: rows))
        }
        if let collaborators = model.snapshot?.collaborators, !collaborators.isEmpty {
            let rows = collaborators.map { other in
                let relation = other.contacted && other.contactedBy ? L10n.text("互相联系") : other.contacted ? L10n.text("本会话联系了它") : L10n.text("它联系了本会话")
                return agent(other.conversationId, in: "collaborator", title: other.title, failed: false,
                             detail: [other.runtimeName, relation].compactMap { $0 }.joined(separator: "\n"))
            }
            sections.append(.init(id: "collaborators", title: L10n.text("协作"), rows: rows))
        }
        empty.text = sections.isEmpty ? L10n.text("没有关联代理") : nil
        list.apply(sections)
    }

    private static func isWorking(_ activity: ConversationActivityFact) -> Bool {
        activity.running
    }

    private func closeSheet() {
        if fixedPanel == nil { controller.inspectorVisible = false }
    }

    private func open(_ id: String, newWindow: Bool) {
        guard let shownModel, let source = controller.linkedOrigin(shownModel) else { return }
        controller.openLinked(id, opening: newWindow ? .window : .current, from: source)
        closeSheet()
    }

    private func stopReadingTasks() {
        taskRead?.cancel()
        taskRead = nil
        taskObservation = nil
        tasks = nil
    }

    private func showTasks(_ model: ConversationModel) {
        list.accessibilityIdentifier = "backgroundTasks"
        guard let shown = model.snapshot, !model.isNew,
              let kind = controller.browser(for: model)?.runtimes.first(where: { $0.id == shown.contextRuntimeId })?.typeId,
              kind == .pi || kind == .claudeCode || kind == .codex166 else {
            stopReadingTasks()
            empty.text = L10n.text("此会话的代理不提供后台任务")
            list.apply([])
            return
        }
        if tasks?.peer != model.peer || tasks?.runtimeID != shown.contextRuntimeId || tasks?.conversationID != shown.conversation.id {
            stopReadingTasks()
            let tasks = BackgroundTasksModel(client: model.client, peer: model.peer, runtimeID: shown.contextRuntimeId, conversationID: shown.conversation.id)
            self.tasks = tasks
            taskObservation = tasks.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }
            taskRead = Task { await tasks.follow() }
        }
        guard let tasks else { return }
        let displayed = tasks.listed
        let running = displayed.filter { !$0.status.isTerminal }
        let finished = displayed.filter { $0.status.isTerminal }
        var sections: [WorkspacePanelList.Section] = []
        if let issue = tasks.issue {
            actions["retry"] = { Task { await tasks.reload(manual: true) } }
            sections.append(.init(id: "issue", rows: [
                .init(id: "retry", title: tasks.live == true ? L10n.text("后台任务操作失败，点按重试") : L10n.text("无法读取后台任务，点按重试"),
                      detail: issue, symbol: "exclamationmark.triangle", enabled: !tasks.refreshing)
            ]))
            if tasks.refreshing { actions["retry"] = nil }
        } else if tasks.live == false {
            sections.append(.init(id: "notice", rows: [
                .init(id: "offline", title: L10n.text("暂无实时任务状态"), detail: L10n.text("历史任务通知仍可在会话消息中查看。"), symbol: "bolt.slash", enabled: false)
            ]))
        }
        func row(_ task: BackgroundTaskInfo) -> WorkspacePanelList.Row {
            let id = "task:" + task.id
            actions[id] = { [weak self] in self?.showTask(task.id, in: tasks) }
            return .init(id: id, title: task.title, detail: task.kindLabel + "\n" + task.status.label,
                         symbol: task.status == .failed ? "exclamationmark.circle" : "terminal",
                         tint: task.status == .failed ? .systemRed : .secondaryLabel, disclosure: true)
        }
        if !running.isEmpty { sections.append(.init(id: "active", title: L10n.text("进行中"), rows: running.map(row))) }
        if !finished.isEmpty {
            actions["finished"] = { tasks.finishedExpanded.toggle() }
            var rows = [WorkspacePanelList.Row(id: "finished", title: L10n.text("已结束（{value}）", finished.count),
                                               symbol: tasks.finishedExpanded ? "chevron.down" : "chevron.right")]
            if tasks.finishedExpanded {
                rows += finished.map(row)
                actions["clear"] = { tasks.clearFinished() }
                rows.append(.init(id: "clear", title: L10n.text("清理已结束的任务"), symbol: "trash"))
            }
            sections.append(.init(id: "finished", rows: rows))
        }
        if tasks.hasCleared {
            actions["restore"] = { tasks.restoreFinished() }
            sections.append(.init(id: "restore", rows: [.init(id: "restore", title: L10n.text("恢复显示"), symbol: "arrow.uturn.backward")]))
        }
        if sections.isEmpty { empty.text = tasks.live == nil ? L10n.text("正在读取后台任务…") : L10n.text("没有后台任务") }
        footer.text = displayed.isEmpty ? nil : L10n.text("{value} 个任务", displayed.count)
        list.apply(sections)
    }

    private func updateDockTaskButton() {
        let detail = taskDetail != nil
        let label = detail ? L10n.text("返回后台任务") : L10n.text("刷新后台任务")
        if dockTaskButton.accessibilityLabel != label {
            dockTaskButton.accessibilityLabel = label
            dockTaskButton.setImage(UIImage(systemName: detail ? "chevron.backward" : "arrow.clockwise"), for: .normal)
        }
        dockTaskButton.isHidden = !detail && tasks == nil
        dockTaskButton.isEnabled = detail || tasks?.refreshing == false
    }

    private func showTask(_ id: String, in tasks: BackgroundTasksModel) {
        guard let shownModel, let source = controller.linkedOrigin(shownModel) else { return }
        let detail = BackgroundTaskViewController(id: id, model: tasks) { [weak self] child in
            guard let self else { return }
            controller.openLinked(child, opening: .current, from: source)
            closeSheet()
        }
        navigationController?.pushViewController(detail, animated: true)
        if fixedPanel == .tasks { updateDockTaskButton() }
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        list.item(at: indexPath).flatMap { actions[$0] } != nil
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        list.deselectItem(at: indexPath, animated: false)
        if let id = list.item(at: indexPath) { actions[id]?() }
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemAt indexPath: IndexPath,
                        point: CGPoint) -> UIContextMenuConfiguration? {
        guard let key = list.item(at: indexPath) else { return nil }
        guard let shownModel, let origin = controller.linkedOrigin(shownModel) else { return nil }
        if let id = linkedRows[key] {
            return UIContextMenuConfiguration(identifier: nil, previewProvider: { [weak self] in self?.list.preview(for: key) }) { [weak self] _ in
                guard let self else { return nil }
                return UIMenu(children: controller.linkedActions(id, from: origin, presenter: self))
            }
        }
        guard key.hasPrefix("task:"), let tasks, let task = tasks.tasks.first(where: { "task:" + $0.id == key }) else { return nil }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: { [weak self] in self?.list.preview(for: key) }) { [weak self] _ in
            var children: [UIMenuElement] = [UIAction(title: L10n.text("查看任务")) { [weak self] _ in self?.showTask(task.id, in: tasks) }]
            if let self, let child = task.conversationId {
                children.append(UIMenu(title: L10n.text("打开子会话"), children: controller.linkedActions(child, from: origin, presenter: self)))
            }
            if task.canStop {
                children.append(UIAction(title: L10n.text("停止任务"), attributes: tasks.stopping.contains(task.id) ? [.destructive, .disabled] : .destructive) { _ in
                    Task { await tasks.stop(task) }
                })
            }
            return UIMenu(children: children)
        }
    }

    deinit { taskRead?.cancel() }
}

@MainActor
private final class BackgroundTaskViewController: UIViewController {
    private let id: String
    private let model: BackgroundTasksModel
    private let open: (String) -> Void
    private let body = UITextView()
    private let status = UILabel()
    private var observation: AnyCancellable?
    private var read: Task<Void, Never>?
    private var scheduled = false
    private var readable = false
    private var display: Display?
    private lazy var actionsButton = UIBarButtonItem(image: UIImage(systemName: "ellipsis.circle"), menu: UIMenu(children: [
        UIDeferredMenuElement.uncached { [weak self] complete in complete(self?.menuActions() ?? []) },
    ]))

    private struct Display: Equatable {
        var title: String
        var status: String
        var output: String
        var child: String?
        var canRead: Bool
        var reading: Bool
        var canStop: Bool
        var stopping: Bool
    }

    init(id: String, model: BackgroundTasksModel, open: @escaping (String) -> Void) {
        self.id = id
        self.model = model
        self.open = open
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        body.isEditable = false
        body.font = .monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .callout).pointSize, weight: .regular)
        status.font = .preferredFont(forTextStyle: .footnote)
        status.textColor = .secondaryLabel
        status.numberOfLines = 0
        if navigationController?.isNavigationBarHidden != true {
            actionsButton.accessibilityLabel = L10n.text("任务操作")
            navigationItem.rightBarButtonItem = actionsButton
        }
        let stack = UIStackView(arrangedSubviews: [status, body])
        stack.axis = .vertical
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: area.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: area.trailingAnchor, constant: -12),
            stack.topAnchor.constraint(equalTo: area.topAnchor, constant: 12),
            stack.bottomAnchor.constraint(equalTo: area.bottomAnchor),
        ])
        observation = model.objectWillChange.sink { [weak self] _ in
            guard let self, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.scheduled = false
                self?.refresh()
            }
        }
        refresh()
    }

    private func refresh() {
        guard let task = model.tasks.first(where: { $0.id == id }) else {
            navigationController?.popViewController(animated: true)
            return
        }
        if task.canReadOutput != readable {
            readable = task.canReadOutput
            if readable { readOutput() } else { read?.cancel() }
        }
        let output = model.output.flatMap { $0.taskId == id ? $0 : nil }
        var message = model.outputIssue ?? output.map { $0.text.nonEmpty ?? L10n.text("暂时没有输出。") }
            ?? (readable ? L10n.text("正在读取输出…") : L10n.text("当前没有可读取的输出。"))
        if output?.truncated == true { message += L10n.text("\n\n输出已截取，完整内容请在原生工具中查看。") }
        let next = Display(title: task.title, status: task.kindLabel + "\n" + task.status.label,
                           output: message, child: task.conversationId, canRead: readable,
                           reading: model.readingOutput, canStop: task.canStop, stopping: model.stopping.contains(id))
        guard display != next else { return }
        if display?.output != next.output { body.text = next.output }
        display = next
        if navigationController?.isNavigationBarHidden == true {
            status.text = next.title + "\n" + next.status
        } else {
            navigationItem.title = next.title
            status.text = next.status
            actionsButton.isEnabled = next.child != nil || next.canRead || next.canStop
        }
    }

    func menuActions() -> [UIAction] {
        guard let display else { return [] }
        var actions: [UIAction] = []
        if let child = display.child {
            actions.append(UIAction(title: L10n.text("打开子会话"), image: UIImage(systemName: "arrow.up.forward.app")) { [weak self] _ in self?.open(child) })
        }
        if display.canRead {
            actions.append(UIAction(title: L10n.text("刷新任务输出"), image: UIImage(systemName: "arrow.clockwise"),
                                    attributes: display.reading ? .disabled : []) { [weak self] _ in self?.readOutput() })
        }
        if display.canStop {
            actions.append(UIAction(title: L10n.text("停止任务"), image: UIImage(systemName: "stop.circle"),
                                    attributes: display.stopping ? [.destructive, .disabled] : .destructive) { [weak self] _ in
                guard let self, let task = self.model.tasks.first(where: { $0.id == self.id }) else { return }
                Task { await self.model.stop(task) }
            })
        }
        return actions
    }

    private func readOutput() {
        guard let task = model.tasks.first(where: { $0.id == id }) else { return }
        read?.cancel()
        read = Task { [model] in await model.readOutput(task) }
    }

    deinit { read?.cancel() }
}

#if DEBUG
extension ConversationInspectorViewController {
    var acceptancePanel: String {
        if let fixedPanel { return fixedPanel.rawValue }
        let index = picker.selectedSegmentIndex
        return panels.indices.contains(index) ? picker.titleForSegment(at: index) ?? "" : ""
    }
    var acceptanceRows: [[String: String]] { list.acceptanceRows }
}
#endif
