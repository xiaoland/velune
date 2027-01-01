import AppKit
import VeluneBindings

@MainActor final class BackgroundTaskDetailController: NSViewController {
    private let initial: BackgroundTaskInfo
    private let model: BackgroundTasksModel
    private let back: () -> Void
    private let open: (String, LinkedConversationOpening?) -> Void
    private let titleLabel = ToolUI.label(lines: 3)
    private let status = ToolUI.label(secondary: true)
    private let notice = NSView()
    private let output = NSTextView()
    private let truncated = ToolUI.label(L10n.text("输出已截取"), secondary: true)
    private var visible = false
    private var observation: ToolObservation?
    private var canRead = false
    private var outputPolling: Task<Void, Never>?
    private lazy var refreshButton = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("刷新任务状态"))
    private lazy var stop = ToolButton(L10n.text("停止任务")) { [weak self] in
        if let self { model.stop(task) }
    }
    private lazy var child = ToolButton(L10n.text("打开子会话")) { [weak self] in
        if let self, let id = task.conversationId { open(id, nil) }
    }

    private var task: BackgroundTaskInfo {
        if let task = model.tasks.first(where: { $0.id == initial.id }) { return task }
        var last = initial
        if !last.status.isTerminal { last.status = .unknown }
        last.canStop = false
        last.canReadOutput = false
        return last
    }

    init(initial: BackgroundTaskInfo, model: BackgroundTasksModel, back: @escaping () -> Void,
         open: @escaping (String, LinkedConversationOpening?) -> Void) {
        self.initial = initial
        self.model = model
        self.back = back
        self.open = open
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { outputPolling?.cancel() }

    override func loadView() {
        view = NSView()
        refreshButton.setAccessibilityIdentifier("background-task-detail-refresh")
        refreshButton.perform = { [weak self] in self?.reload() }
        let header = ToolUI.row(ToolButton(L10n.text("返回列表"), perform: back), NSView(), stop, refreshButton)
        let metadata = ToolUI.row(status, child)
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.documentView = output
        output.isEditable = false
        output.isRichText = false
        output.isVerticallyResizable = true
        output.autoresizingMask = [.width]
        output.textContainer?.widthTracksTextView = true
        output.textContainerInset = NSSize(width: 6, height: 6)
        output.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        let stack = ToolUI.column([header, titleLabel, metadata, notice, scroll, truncated])
        ToolUI.pin(stack, in: view, inset: 10)
        for child in [header, titleLabel, metadata, notice, scroll, truncated] { ToolUI.width(child, in: stack) }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        changes.watch(model.feedback)
        changes.watch(model.outputFeedback)
        observation = changes
        render()
    }

    func setVisible(_ visible: Bool) {
        guard visible != self.visible else { return }
        self.visible = visible
        if visible, task.canReadOutput { readOutput() }
        else if !visible { stopReading() }
    }

    private func reload() {
        guard refreshButton.isEnabled else { return }
        if task.canReadOutput && (model.issue == nil || model.outputIssue(for: task.id) != nil) {
            model.outputFeedback.begin()
            readOutput()
        } else {
            model.reload(manual: true)
        }
    }

    private func readOutput() {
        guard visible else { return }
        outputPolling?.cancel()
        let changes = model.outputChanges()
        model.readOutput(task, refresh: true)
        outputPolling = Task { [weak self] in
            for await _ in changes {
                guard !Task.isCancelled, let self, visible, model.readingOutput, task.canReadOutput else { return }
                model.readOutput(task)
            }
        }
    }

    private func stopReading() {
        outputPolling?.cancel()
        outputPolling = nil
        model.stopReadingOutput()
    }

    private func render() {
        let task = task
        if visible, canRead != task.canReadOutput {
            if task.canReadOutput { readOutput() }
            else { stopReading() }
        }
        canRead = task.canReadOutput
        let value = model.output.flatMap { $0.taskId == task.id ? $0 : nil }
        let outputIssue = model.outputIssue(for: task.id)
        titleLabel.stringValue = task.title
        let statusText = model.stopping.contains(task.id) ? L10n.text("正在停止") : task.status.label
        status.stringValue = L10n.text("{0}，{1}", task.kindLabel, statusText)
        child.isHidden = task.conversationId == nil
        stop.isHidden = !task.canStop
        stop.isEnabled = !model.stopping.contains(task.id)
        let refreshesOutput = task.canReadOutput && (model.issue == nil || outputIssue != nil)
        refreshButton.setSymbol("arrow.clockwise", label: refreshesOutput ? L10n.text("刷新任务输出") : L10n.text("刷新任务状态"))
        refreshButton.showFeedback(model.outputFeedback.phase != .idle ? model.outputFeedback.phase : model.feedback.phase)
        refreshButton.isEnabled = refreshesOutput ? !model.readingOutput : !model.refreshing
        notice.subviews.forEach { $0.removeFromSuperview() }
        if let issue = refreshesOutput ? outputIssue : model.issue {
            ToolUI.pin(ReadFailureView(title: refreshesOutput ? L10n.text("无法读取输出") : L10n.text("任务状态暂不可用"),
                                       detail: L10n.diagnostic(issue), retryDisabled: !refreshButton.isEnabled) { [weak self] in self?.reload() }, in: notice)
        }
        notice.isHidden = notice.subviews.isEmpty
        let text: String
        if let value, value.status == .ready { text = value.text.isEmpty ? L10n.text("暂时没有输出。") : value.text }
        else if outputIssue != nil { text = "" }
        else if task.canReadOutput { text = L10n.text("正在读取输出…") }
        else if task.status == .unknown { text = L10n.text("历史回执不能确认任务仍在运行，当前没有可读取的输出。") }
        else { text = L10n.text("代理尚未提供此任务的输出。") }
        if text != output.string { output.string = text }
        truncated.isHidden = value?.truncated != true
    }
}
