import AppKit
import VeluneBindings

@MainActor final class ProblemsWindowController: NSViewController, AuxiliaryToolbarSource {
    private enum DetailKey: Equatable {
        case placeholder(String)
        case problem(String, AppProblem)
        case recovery(String, String, DetachedRecoveryProblem)
        case recoveryFailure(String, String, String)
        case attachment(ComposerAttachmentProblem)
    }

    private let model: MergedProblemsModel
    private let selection: ProblemSelection
    private let pasteboard: NSPasteboard
    private let table = ToolTable(label: L10n.text("问题"))
    private let detailPane = NSView()
    private var detail: ProblemDetailController?
    private var currentDetail: DetailKey?
    private weak var discardButton: NSButton?
    private var selectedRowID: String?
    private var recoveryByRowID: [String: (MergedProblemsModel.Device, DetachedRecoveryProblem)] = [:]
    private var failureByRowID: [String: (MergedProblemsModel.Device, String)] = [:]
    private var attachmentByRowID: [String: ComposerAttachmentProblem] = [:]
    private var observation: ToolObservation?
    private let refreshRecoveriesButton = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("刷新轮次恢复"))
    private let clear = ToolbarButtonView(symbol: "trash", label: L10n.text("清除所有问题记录…"),
                                          identifier: "clear-all", toggles: false)

    init(model: MergedProblemsModel, selection: ProblemSelection, pasteboard: NSPasteboard = .general) {
        self.model = model
        self.selection = selection
        self.pasteboard = pasteboard
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func toolbarControls() -> [AuxiliaryToolToolbar.Control] {
        _ = view
        return [
            .init("refresh-recoveries", L10n.text("刷新轮次恢复"), refreshRecoveriesButton),
            .init("clear-all", L10n.text("清除所有问题记录…"), clear),
        ]
    }

    override func loadView() {
        view = NSView()
        refreshRecoveriesButton.setAccessibilityIdentifier("refresh-recoveries")
        refreshRecoveriesButton.observeFeedback(model.recoveriesFeedback)
        refreshRecoveriesButton.perform = { [weak model] in model?.refreshRecoveries(manual: true) }
        clear.perform = { [weak self] in self?.confirmClear() }
        let split = ToolUI.split(left: table.scrollHost(), right: detailPane, leftWidth: 270, leftMinimum: 220, rightMinimum: 320)
        addChild(split)
        ToolUI.pin(split.view, in: view, inset: 12)
        table.rowHeight = 56
        table.selectionChanged = { [weak self] in
            guard let self else { return }
            selectedRowID = table.selection.first
            selection.id = selectedRowID.flatMap { self.entry($0)?.id }
            refreshDetail()
        }
        table.returnActivates = true
        table.activate = { [weak self] id in
            if let entry = self?.entry(id) { ProblemDetailWindows.shared.present(entry) }
        }
        table.contextMenu = { [weak self] id in
            guard let self, let id, let entry = entry(id) else { return nil }
            let menu = NSMenu.workspace()
            menu.command(L10n.text("在独立窗口中打开")) { ProblemDetailWindows.shared.present(entry) }
            menu.divider()
            @MainActor func copy(_ label: String, _ value: @escaping () -> String) {
                menu.command(label) { [pasteboard] in
                    pasteboard.clearContents()
                    pasteboard.setString(value(), forType: .string)
                }
            }
            copy(L10n.text("复制问题编号")) { entry.id }
            if let operation = entry.problem.operationID, !operation.isEmpty {
                copy(L10n.text("复制操作编号")) { operation }
            }
            copy(L10n.text("复制诊断")) { entry.diagnosticText }
            return menu
        }
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(model)
        changes.watch(selection)
        observation = changes
        if !model.refreshing && !model.discarding { model.refreshRecoveries() }
        refresh()
    }

    private var selected: MergedProblem? { (model.entries + model.storageFailures + model.notices).first { $0.id == selection.id } }

    private func entry(_ id: String) -> MergedProblem? { (model.entries + model.storageFailures + model.notices).first { $0.id == id } }

    private func refresh() {
        var rows: [ToolTable.Row] = []
        recoveryByRowID = [:]
        failureByRowID = [:]
        attachmentByRowID = [:]
        for device in model.devices {
            for problem in model.attachmentProblems[device.id, default: []] {
                let rowID = "attachment:\(device.id):\(problem.inputId):\(problem.attachmentId)"
                attachmentByRowID[rowID] = problem
                rows.append(.init(id: rowID, title: L10n.text("无法发送草稿附件"), detail: problem.name, footnote: device.name,
                                  symbol: "exclamationmark.triangle", help: L10n.diagnostic(problem.detail)))
            }
            let recovery = model.recoveryStatus(for: device)
            if let failure = recovery.failure {
                let rowID = "recovery-failure:\(device.id)"
                failureByRowID[rowID] = (device, failure)
                rows.append(.init(id: rowID, title: L10n.text("无法读取轮次恢复"), detail: failure, footnote: device.name,
                                  symbol: "exclamationmark.triangle", help: failure))
            }
            for item in recovery.entries {
                let rowID = "recovery:\(device.id):\(item.recoveryId)"
                recoveryByRowID[rowID] = (device, item)
                rows.append(.init(id: rowID, title: L10n.text("无法恢复远端轮次"), detail: L10n.diagnostic(item.detail), footnote: device.name,
                                  symbol: "exclamationmark.triangle", help: L10n.diagnostic(item.detail)))
            }
        }
        for entry in (model.entries + model.storageFailures + model.notices).reversed() {
            let problem = entry.problem
            let date = problem.occurredAt.formatted(.dateTime.month().day().hour().minute().second())
            let metadata = entry.device.isEmpty ? date : L10n.text("{0}，{1}", date, entry.device)
            let state = problem.stateText
            let detail = problem.explanation ?? problem.localizedDetail
            rows.append(.init(id: entry.id, title: problem.headline, detail: detail, footnote: metadata,
                              symbol: problem.isOpen ? "exclamationmark.triangle" : "checkmark.circle",
                              help: [state, metadata, detail, problem.explanation.map { _ in problem.localizedDetail }].compactMap { $0 }.joined(separator: "\n")))
        }
        let validIDs = Set(rows.map(\.id))
        let activeRowID = selection.id ?? (selectedRowID.flatMap { validIDs.contains($0) ? $0 : nil })
        selectedRowID = activeRowID
        table.apply(rows, selection: activeRowID.map { [$0] } ?? [])

        let waiting = model.discarding ? L10n.text("正在放弃轮次恢复。") : model.refreshing ? L10n.text("正在刷新轮次恢复。") : nil
        ToolUI.availability(refreshRecoveriesButton, blocked: waiting, help: L10n.text("刷新轮次恢复"))
        ToolUI.availability(clear, blocked: model.entries.isEmpty ? L10n.text("没有可清除的问题记录。") : nil, help: L10n.text("清除所有问题记录…"))
        refreshDetail()
    }

    private func refreshDetail() {
        if let selected {
            let key = DetailKey.problem(selected.device, selected.problem)
            guard currentDetail != key || detailPane.subviews.isEmpty else { return }
            currentDetail = key
            detail?.removeFromParent()
            let controller = ProblemDetailController(entry: selected, pasteboard: pasteboard)
            detail = controller
            addChild(controller)
            ToolUI.replace(detailPane, with: controller.view)
            return
        }
        if let rowID = selectedRowID, let (device, item) = recoveryByRowID[rowID] {
            let key = DetailKey.recovery(device.id, device.name, item)
            let waiting = model.discarding ? L10n.text("正在放弃轮次恢复。") : model.recoveryStatus(for: device).refreshing ? L10n.text("正在刷新此设备的恢复状态。") : nil
            if currentDetail == key, let discardButton {
                ToolUI.availability(discardButton, blocked: waiting)
                return
            }
            currentDetail = key
            detail?.removeFromParent()
            detail = nil
            let discard = ToolButton(L10n.text("放弃恢复")) { [weak self] in
                self?.confirmDiscard(device: device, entry: item)
            }
            discardButton = discard
            ToolUI.availability(discard, blocked: waiting)
            let meta = ToolUI.label(L10n.text("设备：{0}\n会话：{1}\n代理：{2}", device.name, item.conversationId, item.runtimeId), secondary: true, lines: 0)
            meta.isSelectable = true
            let body = ToolUI.label(L10n.diagnostic(item.detail), lines: 0)
            body.isSelectable = true
            let content = ToolUI.column([ToolUI.heading(L10n.text("无法恢复远端轮次")), body, meta, discard], spacing: 10)
            showScrollable(content)
            return
        }
        if let rowID = selectedRowID, let problem = attachmentByRowID[rowID] {
            let key = DetailKey.attachment(problem)
            guard currentDetail != key || detailPane.subviews.isEmpty else { return }
            currentDetail = key
            detail?.removeFromParent()
            detail = nil
            let body = ToolUI.label(L10n.diagnostic(problem.detail), lines: 0)
            body.isSelectable = true
            let content = ToolUI.column([ToolUI.heading(problem.name), body], spacing: 10)
            showScrollable(content)
            return
        }
        if let rowID = selectedRowID, let (device, failure) = failureByRowID[rowID] {
            let key = DetailKey.recoveryFailure(device.id, device.name, failure)
            guard currentDetail != key || detailPane.subviews.isEmpty else { return }
            currentDetail = key
            detail?.removeFromParent()
            detail = nil
            let body = ToolUI.label(failure, secondary: true, lines: 0)
            body.isSelectable = true
            let content = ToolUI.column([ToolUI.heading(L10n.text("轮次恢复（{value}）", device.name)), body], spacing: 10)
            showScrollable(content)
            return
        }
        let message = !table.rows.isEmpty ? L10n.text("选择一个问题") : !model.refreshing ? L10n.text("没有问题") : L10n.text("正在读取轮次恢复…")
        guard currentDetail != .placeholder(message) else { return }
        currentDetail = .placeholder(message)
        detail?.removeFromParent()
        detail = nil
        let empty = ToolUI.label(message, secondary: true)
        empty.alignment = .center
        ToolUI.replace(detailPane, with: empty)
    }

    private func showScrollable(_ content: NSStackView) {
        for child in content.arrangedSubviews where child is NSTextField { ToolUI.width(child, in: content) }
        ToolUI.replace(detailPane, with: ToolUI.scroll(content, inset: 16))
    }

    private func confirmDiscard(device: MergedProblemsModel.Device, entry: DetachedRecoveryProblem) {
        ToolUI.confirm(in: view.window, title: L10n.text("放弃恢复？"),
                       detail: L10n.text("Velune 将停止尝试恢复这一轮。已有会话、消息和草稿会保留。"),
                       action: L10n.text("放弃恢复"), destructive: true) { [weak model] in
            model?.discardRecovery(device: device, entry: entry)
        }
    }

    private func confirmClear() {
        ToolUI.confirm(in: view.window, title: L10n.text("清除所有问题记录？"), detail: L10n.text("将清除本机及已连接设备的问题记录。"),
                       action: L10n.text("全部清除"), destructive: true) { [weak model] in model?.clearAll() }
    }
}
