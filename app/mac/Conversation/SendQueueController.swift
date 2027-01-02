import AppKit
import Combine
import VeluneBindings

@MainActor final class SendQueueController: NSViewController, NSTableViewDataSource, NSTableViewDelegate {
    private static let dragType = NSPasteboard.PasteboardType("com.velune.send-queue-item")
    private let store: ConversationStore
    private let prepareContext: () -> Void
    private let edit: (QueuedMessageEditingSession) -> Void
    private let table = SendQueueTable()
    private let scroll = NSScrollView()
    private let status = NSTextField(labelWithString: "")
    private let count = NSTextField(labelWithString: "")
    private lazy var primary = ConversationActionButton("") { [weak self] in self?.primaryAction?() }
    private lazy var secondary = ConversationActionButton(L10n.text("放弃")) { [weak self] in self?.secondaryAction?() }
    private var primaryAction: (() -> Void)?
    private var secondaryAction: (() -> Void)?
    private var scrollHeight: NSLayoutConstraint?
    private var rows: [QueuedMessage] = []
    private var orderingWarningDragID: String?
    private var dispatchingID: String?
    private var observation: AnyCancellable?
    private var editObservation: AnyCancellable?
    private weak var composer: ComposerModel?
    private var lockedHead: String? { store.followUp.queue.first(where: \.deliveryLocked)?.id }

    init(store: ConversationStore, composer: ComposerModel, prepareContext: @escaping () -> Void,
         edit: @escaping (QueuedMessageEditingSession) -> Void) {
        self.store = store
        self.prepareContext = prepareContext
        self.edit = edit
        super.init(nibName: nil, bundle: nil)
        bindComposer(composer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func bindComposer(_ composer: ComposerModel) {
        guard self.composer !== composer else { return }
        self.composer = composer
        editObservation = composer.$queueEditRequest
            .filter { [weak composer, weak store] _ in composer?.store === store }
            .receive(on: RunLoop.main).sink { [weak self, weak composer] request in
            guard let self, let composer, self.composer === composer, let request,
                  composer.queueEditRequest?.id == request.id else { return }
            composer.queueEditRequest = nil
            openEditor(request.id)
        }
    }

    override func loadView() {
        let column = NSTableColumn(identifier: .init("message"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.rowHeight = 24
        table.intercellSpacing = .zero
        table.style = .plain
        table.allowsMultipleSelection = true
        table.setAccessibilityLabel(L10n.text("发送队列"))
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.doubleAction = #selector(editSelected)
        table.editSelection = { [weak self] in self?.editSelected() }
        table.makeMenu = { [weak self] in self?.selectionMenu() }
        table.deleteSelection = { [weak self] in
            guard let self else { return }
            remove(selectedMessages)
        }
        table.registerForDraggedTypes([Self.dragType])
        table.setDraggingSourceOperationMask(.move, forLocal: true)
        table.setDraggingSourceOperationMask([], forLocal: false)
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        let height = scroll.heightAnchor.constraint(equalToConstant: 0)
        scrollHeight = height
        height.isActive = true
        for label in [status, count] { label.textColor = .secondaryLabelColor }
        status.lineBreakMode = .byTruncatingTail
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        primary.controlSize = .small
        secondary.controlSize = .small
        let header = NSStackView(views: [status, NSView(), count, primary, secondary])
        let stack = conversationStack([header, scroll], spacing: 4)
        stack.edgeInsets = NSEdgeInsets(top: 8, left: 0, bottom: 8, right: 0)
        view = stack
        observation = store.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in self?.refresh() }
        refresh()
    }

    private func refresh() {
        let queue = store.followUp.queue + store.pendingQueuedMessages
        let context = store.followUp.contextPreparation
        let dispatching = context?.isDispatching == true ? context?.queuedMessageId : nil
        if rows != queue || dispatchingID != dispatching {
            dispatchingID = dispatching
            let selection = selectedIDs
            rows = queue
            table.reloadData()
            table.selectRowIndexes(IndexSet(rows.indices.filter { selection.contains(rows[$0].id) }), byExtendingSelection: false)
            scrollHeight?.constant = CGFloat(min(rows.count, 4)) * table.rowHeight + 2
            scroll.isHidden = queue.isEmpty
        } else if queue.isEmpty { scroll.isHidden = true }
        let pending = queue.count(where: \.pendingSteer)
        let title = pending == 0 ? L10n.text("排队 {value} 条", queue.count) : pending == queue.count
            ? L10n.text("待插入 {value} 条，等待工具调用结束", pending) : L10n.text("排队 {0} 条（{1} 条待插入）", queue.count, pending)
        let followUp = store.followUp
        let canSend = !store.isChangingSendQueue && store.inputAccess == .editable
        status.toolTip = nil
        count.stringValue = ""
        primary.isHidden = true
        secondary.isHidden = true
        switch (followUp.paused, followUp.waiting, followUp.contextPreparation) {
        case _ where !queue.isEmpty && followUp.externalController != nil:
            if let owner = followUp.externalController { status.stringValue = L10n.text("等待 {value} 执行", L10n.text(owner.name)) }
            count.stringValue = title
        case (.deliveryUnknown, _, _) where lockedHead != nil:
            guard let head = followUp.queue.first(where: \.deliveryLocked) else { return }
            status.stringValue = QueuePause.deliveryUnknown.explanation
            let retry = head.actions.retryUnknown
            setPrimary(L10n.text("再次发送"), enabled: retry.enabled && !store.isChangingSendQueue,
                       help: retry.enabled ? L10n.text("原消息可能已发送；再次发送可能产生重复消息。") : actionReason(retry)) { [store] in
                store.resolveQueuedDelivery(head, by: .retry)
            }
            let discard = head.actions.discardUnknown
            secondary.isHidden = false
            secondary.isEnabled = discard.enabled && !store.isChangingSendQueue
            secondary.toolTip = discard.enabled ? nil : actionReason(discard)
            secondary.setAccessibilityHelp(secondary.toolTip)
            secondaryAction = { [store] in store.resolveQueuedDelivery(head, by: .discard) }
        case (_, .deliveryConfirmation, _):
            status.stringValue = L10n.text("正在确认队首发送结果")
        case (_, _, let context?) where context.isDispatching:
            status.stringValue = L10n.text("正在接续并发送")
            setPrimary(L10n.text("取消发送"), enabled: store.canCancelContextPreparation, action: store.cancelContextPreparation)
        case (_, _, let context?) where context.isPreparing:
            status.stringValue = L10n.text("正在准备发送上下文")
            count.stringValue = title
            setPrimary(L10n.text("取消压缩"), enabled: store.canCancelContextPreparation, action: store.cancelContextPreparation)
        case (_, _, let context?) where context.canRetrySummary:
            status.stringValue = L10n.text("压缩未完成，消息仍在排队")
            setPrimary(L10n.text("重试压缩…"), enabled: canSend, action: prepareContext)
        case (let pause?, _, _):
            status.stringValue = pause.explanation
            if !queue.isEmpty { setPrimary(L10n.text("继续发送"), enabled: canSend, action: store.resumeQueue) }
        case _ where followUp.isCompacting:
            status.stringValue = L10n.text("正在压缩上下文")
            count.stringValue = queue.isEmpty ? L10n.text("可继续排队") : title
        case (_, .control, _):
            status.stringValue = L10n.text("等待会话控制权")
            status.toolTip = store.inputLockMessage ?? L10n.text("正在确认会话控制权")
        case _ where followUp.waitingForSubAgents:
            status.stringValue = L10n.text("后台工作仍在运行；结束后发送")
            status.toolTip = L10n.text("下一条需要重新启动代理。可在协作 Agent 和后台任务中查看当前工作。")
            if followUp.canStopSubAgents { setPrimary(L10n.text("停止全部后台工作并发送"), enabled: store.canStopSubAgents, action: store.stopSubAgents) }
        default: status.stringValue = title
        }
        if status.toolTip == nil { status.toolTip = status.stringValue }
        count.isHidden = count.stringValue.isEmpty
    }

    private func setPrimary(_ title: String, enabled: Bool = true, help: String? = nil, action: @escaping () -> Void) {
        primary.title = title
        primary.isEnabled = enabled
        primary.isHidden = false
        primary.toolTip = help ?? (enabled ? nil : store.inputLockMessage ?? L10n.text("请等待当前操作完成"))
        primary.setAccessibilityHelp(primary.toolTip)
        primaryAction = action
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }
    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let message = rows[row]
        let text = NSTextField(labelWithString: message.text.isEmpty ? L10n.text("（仅附件）") : message.text)
        text.lineBreakMode = .byTruncatingTail
        text.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let state = NSTextField(labelWithString: message.pendingSteer ? L10n.text("等待工具调用结束") : isPending(message.id) ? L10n.text("排队中") : "")
        let attachments = NSTextField(labelWithString: message.attachments.isEmpty ? "" : L10n.text("附件 {value}", message.attachments.count))
        if let reason = actionReason(message.actions.edit), store.followUp.externalController != nil,
           !isPending(message.id), !message.actions.remove.enabled, !message.actions.steer.enabled {
            state.stringValue = L10n.text("不可修改或中断")
            state.toolTip = reason
            state.setAccessibilityHelp(reason)
        }
        state.textColor = .secondaryLabelColor
        attachments.textColor = .secondaryLabelColor
        let cell = NSStackView(views: [text, NSView(), state, attachments])
        if canDrag(message, row: row) {
            let handle = TableDragHandle()
            handle.configure(title: String(text.stringValue.prefix(60)), id: "queue-order-" + message.id)
            cell.addArrangedSubview(handle)
        }
        cell.edgeInsets = NSEdgeInsets(top: 0, left: 6, bottom: 0, right: 6)
        cell.toolTip = message.text
        return cell
    }

    private var selectedMessages: [QueuedMessage] {
        table.selectedRowIndexes.compactMap { rows.indices.contains($0) ? rows[$0] : nil }
    }
    private var selectedIDs: Set<String> { Set(selectedMessages.map(\.id)) }
    private func isPending(_ id: String) -> Bool { store.pendingQueuedMessages.contains { $0.id == id } }
    private func actionReason(_ review: QueuedMessageActionReview) -> String? {
        review.enabled ? nil : review.disabledReason.map { L10n.text($0) } ?? L10n.text("此操作当前不可用")
    }
    private func moveReason(_ review: QueuedMessageMoveReview?) -> String? {
        guard let review else { return L10n.text("此操作当前不可用") }
        return review.enabled ? nil : review.disabledReason.map { L10n.text($0) } ?? L10n.text("此操作当前不可用")
    }
    func canRemoveSelection(_ messages: [QueuedMessage]) -> Bool {
        !messages.isEmpty && messages.allSatisfy { $0.actions.remove.enabled }
    }
    private func moveReview(_ message: QueuedMessage, to index: Int) -> QueuedMessageMoveReview? {
        guard index >= 0 else { return nil }
        return message.actions.moves.first { $0.rowIndex == UInt32(index) }
    }
    private func canMove(_ message: QueuedMessage, to index: Int) -> Bool {
        moveReview(message, to: index) != nil
    }
    private func canDrag(_ message: QueuedMessage, row: Int) -> Bool {
        !isPending(message.id) && message.actions.moves.contains { $0.enabled }
    }
    private func move(_ message: QueuedMessage, to index: Int) {
        guard let move = moveReview(message, to: index) else {
            store.presentOperationNotice(L10n.text("此操作当前不可用"), source: L10n.text("移动排队消息")); return
        }
        store.moveQueued(message, move: move)
    }
    private func reportOrderingChanged() {
        store.presentOperationNotice(L10n.text("队列顺序已变化，请核对最新队列。"), source: L10n.text("移动排队消息"))
    }

    @objc private func editSelected() {
        if selectedIDs.count == 1, let id = selectedIDs.first { openEditor(id) }
    }
    private func openEditor(_ id: String) {
        guard let session = QueuedMessageEditingSession(store: store, messageID: id) else { return }
        edit(session)
    }
    func remove(_ messages: [QueuedMessage]) {
        for message in messages { store.removeQueued(message) }
    }
    private func selectionMenu() -> NSMenu? {
        let selection = selectedMessages
        let orderingIDs = (store.followUp.queue + store.pendingQueuedMessages).map(\.id)
        let unchangedOrdering = { [store] in (store.followUp.queue + store.pendingQueuedMessages).map(\.id) == orderingIDs }
        let menu = NSMenu.workspace()
        if selection.count == 1, let index = table.selectedRowIndexes.first, !isPending(rows[index].id) {
            let message = rows[index]
            let editReview = message.actions.edit
            menu.command(L10n.text("编辑…"), enabled: editReview.enabled, help: actionReason(editReview)) { [weak self] in self?.openEditor(message.id) }
            let steerReview = message.actions.steer
            menu.command(L10n.text("插入本轮（沿用本轮模型）"), enabled: steerReview.enabled, help: actionReason(steerReview)) { [store] in
                store.steerQueued(message)
            }
            menu.divider()
            let front = message.actions.moves.first { $0.operationIndex == 0 }
            menu.command(L10n.text("移到最前"), enabled: front?.enabled == true, help: moveReason(front)) { [weak self] in
                guard let self, let front else { return }
                if unchangedOrdering() { self.move(message, to: Int(front.rowIndex)) }
                else { self.reportOrderingChanged() }
            }
            let up = moveReview(message, to: index - 1)
            let down = moveReview(message, to: index + 1)
            menu.command(L10n.text("上移"), enabled: up?.enabled == true, help: moveReason(up)) { [weak self] in
                guard let self else { return }
                if unchangedOrdering() { self.move(message, to: index - 1) }
                else { self.reportOrderingChanged() }
            }
            menu.command(L10n.text("下移"), enabled: down?.enabled == true, help: moveReason(down)) { [weak self] in
                guard let self else { return }
                if unchangedOrdering() { self.move(message, to: index + 1) }
                else { self.reportOrderingChanged() }
            }
            menu.divider()
            let busy = store.isChangingSendQueue || store.isShuttingDown
            let withdrawReview = message.actions.withdraw
            menu.command(L10n.text("撤回"), enabled: withdrawReview.enabled && !busy,
                         help: busy ? L10n.text("请等待当前操作完成") : actionReason(withdrawReview)) { [store] in store.withdrawQueued(message) }
        }
        if !selection.isEmpty {
            let enabled = canRemoveSelection(selection)
            let blocked = selection.first { !$0.actions.remove.enabled }
            let help = blocked.flatMap { actionReason($0.actions.remove) } ?? L10n.text("此操作当前不可用")
            menu.command(selection.count > 1 ? L10n.text("删除 {value} 条", selection.count) : L10n.text("删除"),
                         enabled: enabled, help: enabled ? nil : help) { [weak self] in self?.remove(selection) }
        }
        return menu.items.isEmpty ? nil : menu
    }

    func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> (any NSPasteboardWriting)? {
        let message = rows[row]
        guard table.selectedRowIndexes.count <= 1, canDrag(message, row: row) else { return nil }
        let item = NSPasteboardItem()
        item.setString(message.id, forType: Self.dragType)
        orderingWarningDragID = nil
        return item
    }
    func tableView(_ tableView: NSTableView, validateDrop info: any NSDraggingInfo, proposedRow row: Int, proposedDropOperation operation: NSTableView.DropOperation) -> NSDragOperation {
        guard queueDrop(info, row: row) != nil else { return [] }
        table.setDropRow(row, dropOperation: .above)
        return .move
    }
    func tableView(_ tableView: NSTableView, acceptDrop info: any NSDraggingInfo, row: Int, dropOperation: NSTableView.DropOperation) -> Bool {
        guard let (message, index) = queueDrop(info, row: row) else { return false }
        orderingWarningDragID = nil
        move(message, to: index)
        return true
    }
    private func queueDrop(_ info: any NSDraggingInfo, row: Int) -> (QueuedMessage, Int)? {
        guard (info.draggingSource as? NSTableView) === table,
              let id = info.draggingPasteboard.string(forType: Self.dragType) else { return nil }
        let current = store.followUp.queue + store.pendingQueuedMessages
        guard rows.map(\.id) == current.map(\.id) else {
            if orderingWarningDragID != id {
                orderingWarningDragID = id
                reportOrderingChanged()
            }
            return nil
        }
        guard let source = rows.firstIndex(where: { $0.id == id }), !isPending(id) else { return nil }
        let index = row > source ? row - 1 : row
        guard source != index, canMove(rows[source], to: index) else { return nil }
        return (rows[source], index)
    }
}

@MainActor private final class SendQueueTable: NSTableView {
    var makeMenu: (() -> NSMenu?)?
    var editSelection: (() -> Void)?
    var deleteSelection: (() -> Void)?
    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit is TableDragHandle ? self : hit
    }
    override func menu(for event: NSEvent) -> NSMenu? {
        let row = self.row(at: convert(event.locationInWindow, from: nil))
        guard row >= 0 else { return nil }
        if !selectedRowIndexes.contains(row) { selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false) }
        return makeMenu?()
    }
    override func keyDown(with event: NSEvent) {
        guard event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty else {
            return super.keyDown(with: event)
        }
        switch event.keyCode {
        case 36, 76: if !event.isARepeat { editSelection?() }
        case 51, 117: if !event.isARepeat { deleteSelection?() }
        default: super.keyDown(with: event)
        }
    }
}
