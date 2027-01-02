import Combine
import SwiftUI
import UIKit

struct QueueSummary: Equatable {
    let title: String
    let detail: String?
    let symbol: String

    init?(_ followUp: FollowUp) {
        let queue = followUp.queue
        guard !queue.isEmpty else { return nil }
        let pending = queue.count(where: \.pendingSteer)
        title = pending == 0 ? L10n.text("排队 {value} 条", queue.count) :
            pending == queue.count ? L10n.text("待插入（{value}）", pending) :
            L10n.text("排队 {0} 条（{1} 条待插入）", queue.count, pending)
        symbol = followUp.paused != nil ? "pause.circle" : pending == queue.count ? "arrow.turn.up.left" : "list.bullet"
        if let owner = followUp.externalController {
            detail = L10n.text("等待 {value} 执行", L10n.text(owner.name))
            return
        }
        switch (followUp.paused, followUp.waiting, followUp.contextPreparation) {
        case (.deliveryUnknown, _, _): detail = L10n.text("第一条发送结果未知，请先核对会话")
        case (_, .deliveryConfirmation, _): detail = L10n.text("正在确认队首发送结果")
        case (_, _, let context?) where context.isDispatching: detail = L10n.text("正在接续并发送")
        case (_, _, let context?) where context.isPreparing: detail = L10n.text("正在准备发送上下文")
        case (_, _, let context?) where context.canRetrySummary:
            detail = L10n.text("压缩未完成，消息已保留。请在执行设备上重试压缩。")
        case (.turnStopped, _, _): detail = L10n.text("上一轮已停止")
        case (.turnFailed, _, _): detail = L10n.text("上一轮失败")
        case (.sendFailed, _, _): detail = L10n.text("第一条未能发出")
        case _ where followUp.isCompacting: detail = L10n.text("正在压缩上下文")
        case (_, .contextPreparation, _): detail = L10n.text("正在准备发送上下文")
        case (_, .control, _): detail = L10n.text("等待会话控制权")
        case (_, .subAgents, _): detail = L10n.text("等待后台任务结束后发送")
        default: detail = pending > 0 ? L10n.text("等待工具调用结束") : nil
        }
    }
}

private func queueActionIssue(_ review: QueuedMessageActionReview) -> String? {
    review.enabled ? nil : review.disabledReason.map { L10n.text($0) } ?? L10n.text("此操作当前不可用")
}

private func queueMoveIssue(_ review: QueuedMessageMoveReview) -> String? {
    review.enabled ? nil : review.disabledReason.map { L10n.text($0) } ?? L10n.text("此操作当前不可用")
}

private extension FollowUp {
    var lockedHead: QueuedMessage? { queue.first(where: \.deliveryLocked) }

    func moveReview(from index: Int, to destination: Int) -> QueuedMessageMoveReview? {
        guard queue.indices.contains(index), destination >= 0 else { return nil }
        return queue[index].actions.moves.first { $0.rowIndex == UInt32(destination) }
    }

    func orderOperation(from index: Int, to destination: Int) -> SendQueueOperation? {
        guard index != destination, let move = moveReview(from: index, to: destination) else { return nil }
        return .move(id: queue[index].id, index: move.operationIndex, expectedRevision: move.expectedRevision)
    }

    func canReorder(_ index: Int) -> Bool {
        guard queue.indices.contains(index) else { return false }
        return queue[index].actions.moves.contains { $0.enabled }
    }

    var resumable: Bool {
        guard let paused, paused != .deliveryUnknown, lockedHead == nil, waiting != .deliveryConfirmation else { return false }
        guard let contextPreparation else { return true }
        return !contextPreparation.isDispatching && !contextPreparation.isPreparing && !contextPreparation.canRetrySummary
    }
}

@MainActor
final class ConversationQueueController: DeviceSettingsListController {
    private let model: ConversationModel
    private var drag: (follow: FollowUp, index: Int)?
    private var submittedMove: String?
    private var idle: Bool { !model.loading && !model.busy && !model.composer.discardingDraft }
    private var canSend: Bool { idle && model.snapshot?.actions.inputAccess == .editable }

    init(model: ConversationModel) {
        self.model = model
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = L10n.text("查看排队消息")
        navigationItem.rightBarButtonItem = UIBarButtonItem.done(UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        list.accessibilityIdentifier = "send-queue-list"
        source.reorderingHandlers.canReorderItem = { [weak self] id in
            guard let self, idle, model.queueChanges.isEmpty, let follow = model.presentedFollowUp,
                  let index = follow.queue.firstIndex(where: { "item:" + $0.id == id }),
                  follow.canReorder(index) else { return false }
            drag = (follow, index)
            return true
        }
        source.reorderingHandlers.didReorder = { [weak self] transaction in
            guard let self else { return }
            defer {
                drag = nil
                scheduleRefresh()
            }
            guard let drag, let now = model.presentedFollowUp else {
                model.failure = L10n.text("队列顺序已变化，请核对最新队列。")
                return
            }
            guard idle, model.queueChanges.isEmpty else {
                model.failure = L10n.text("请等待当前操作完成")
                return
            }
            let reviewedOrder = drag.follow.queue.map { "item:" + $0.id }
            guard let section = transaction.initialSnapshot.sectionIdentifiers.last,
                  transaction.initialSnapshot.itemIdentifiers(inSection: section) == reviewedOrder,
                  transaction.finalSnapshot.sectionIdentifiers.last == section,
                  now.queue.map({ "item:" + $0.id }) == reviewedOrder else {
                model.failure = L10n.text("队列顺序已变化，请核对最新队列。")
                return
            }
            let id = drag.follow.queue[drag.index].id
            guard let destination = transaction.finalSnapshot.itemIdentifiers(inSection: section).firstIndex(of: "item:" + id),
                  let move = drag.follow.moveReview(from: drag.index, to: destination) else {
                model.failure = L10n.text("队列顺序已变化，请核对最新队列。")
                return
            }
            submittedMove = id
            model.changeQueue(.move(id: id, index: move.operationIndex, expectedRevision: move.expectedRevision),
                              source: "移动排队消息", message: id)
        }
        model.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }

    // Keep the system's new order visible while the move is in flight.
    override func refreshRows() {
        if let submittedMove, model.queueChanges.contains(submittedMove) { return }
        submittedMove = nil
        super.refreshRows()
    }

    func collectionView(_ collectionView: UICollectionView,
                        targetIndexPathForMoveOfItemFromOriginalIndexPath original: IndexPath,
                        atCurrentIndexPath current: IndexPath, toProposedIndexPath proposed: IndexPath) -> IndexPath {
        guard original.section == proposed.section, let drag, drag.index == original.item else { return current }
        return proposed == original || drag.follow.orderOperation(from: original.item, to: proposed.item) != nil
            ? proposed : current
    }

    override func sections() -> [(String, [Row])] {
        guard let follow = model.presentedFollowUp else { return [] }
        var status: [Row] = []
        if let failure = model.failure {
            status.append(Row(id: "failure", title: failure, symbol: "exclamationmark.circle", enabled: false))
        }
        guard let summary = QueueSummary(follow) else {
            status.append(Row(id: "empty", title: L10n.text("没有排队消息"), enabled: false))
            return [("", status)]
        }
        if let detail = summary.detail {
            status.append(Row(id: "status", title: detail, symbol: summary.symbol, enabled: false))
        }
        if follow.paused == .deliveryUnknown, follow.lockedHead != nil {
            status.append(Row(id: "review", title: L10n.text("核对发送结果…"), symbol: "questionmark.circle", enabled: idle, action: true))
        } else if follow.resumable {
            let resuming = model.queueChanges.contains("queue")
            var row = Row(id: "resume", title: resuming ? L10n.text("正在继续发送…") : L10n.text("继续发送"),
                          detail: [model.queueChangeFailures["queue"], canSend ? nil : model.composer.inputLockMessage].compactMap { $0 }.joined(separator: L10n.text("，")),
                          symbol: "play", enabled: canSend && !resuming, action: true)
            row.busy = resuming
            status.append(row)
        } else if follow.waiting == .subAgents, follow.canStopSubAgents {
            var row = Row(id: "stop-agents", title: model.stoppingSubAgents ? L10n.text("正在停止后台工作…") : L10n.text("停止全部后台工作并发送"),
                          enabled: idle && !model.stoppingSubAgents, action: true)
            row.busy = model.stoppingSubAgents
            status.append(row)
        }
        let rows = follow.queue.enumerated().map { index, item in
            let changing = model.queueChanges.contains(item.id)
            let awaitingProjection = model.composer.pendingQueuedMessages.contains { $0.id == item.id }
            let pending = changing ? L10n.text("正在更新排队消息…") : model.queueChangeFailures[item.id]
            let label = follow.externalController.map { L10n.text("等待 {value} 执行", L10n.text($0.name)) } ?? (awaitingProjection ? L10n.text("排队中") : item.pendingSteer
                ? L10n.text("此消息已安排插入本轮，正在等待当前工具调用结束") : item.editContext.map { model.queuedChoice($0) })
            let attachments = item.attachments.isEmpty ? nil : L10n.text("附件 {value}", item.attachments.count)
            var row = Row(id: "item:" + item.id, title: item.text.isEmpty ? L10n.text("（仅附件）") : String(item.text.prefix(180)),
                          detail: [pending, label, attachments].compactMap { $0 }.joined(separator: L10n.text("，")),
                          symbol: item.deliveryLocked ? "lock" : item.pendingSteer ? "arrow.turn.up.left" : "clock", menu: !changing && !awaitingProjection && follow.externalController == nil)
            row.busy = changing
            row.reorderable = idle && model.queueChanges.isEmpty && follow.canReorder(index)
            return row
        }
        return [("", status), (summary.title, rows)]
    }

    override func select(_ id: String) {
        guard let follow = model.presentedFollowUp else { return }
        switch id {
        case "resume" where follow.resumable && canSend:
            model.changeQueue(.resume, source: "继续发送")
        case "review" where follow.paused == .deliveryUnknown:
            if let item = follow.lockedHead { review(item) }
        case "stop-agents" where follow.waiting == .subAgents && follow.canStopSubAgents:
            model.stopSubAgents()
        default:
            guard let item = follow.queue.first(where: { "item:" + $0.id == id }) else { return }
            if item.actions.edit.enabled, let context = item.editContext { edit(item, context) }
            else if item.deliveryLocked, follow.paused == .deliveryUnknown { review(item) }
            else {
                let controller = UIHostingController(rootView: ScrollView {
                    Text(item.text).textSelection(.enabled).padding()
                })
                controller.title = L10n.text("查看排队消息")
                navigationController?.pushViewController(controller, animated: true)
            }
        }
    }

    private func review(_ item: QueuedMessage) {
        let alert = UIAlertController(title: L10n.text("核对发送结果"),
            message: [item.text.isEmpty ? L10n.text("（仅附件）") : item.text, L10n.text("请核对会话。原消息可能已发送，再次发送可能产生重复消息。")].joined(separator: "\n\n"),
            preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("查看会话"), style: .cancel) { [weak self, model] _ in
            self?.navigationController?.dismiss(animated: true) {
                model.scrollToLatest()
                model.requestReload()
            }
        })
        for retry in [false, true] {
            let reviewed = retry ? item.actions.retryUnknown : item.actions.discardUnknown
            guard let operation = reviewed.operationId else { continue }
            let action = UIAlertAction(title: retry ? L10n.text("再次发送") : L10n.text("放弃"), style: .destructive) { [weak self] _ in
                guard let self else { return }
                guard idle else {
                    model.failure = L10n.text("请等待当前操作完成")
                    return
                }
                model.changeQueue(retry ? .retryUnknown(id: item.id, operationId: operation) :
                    .discardUnknown(id: item.id, operationId: operation), source: retry ? "再次发送" : "放弃", message: item.id)
            }
            action.isEnabled = reviewed.enabled && idle
            alert.addAction(action)
        }
        present(alert, animated: true)
    }

    private func edit(_ item: QueuedMessage, _ context: QueuedMessageEditContext) {
        let host = UIHostingController<QueuedMessageEditor?>(rootView: nil)
        host.rootView = QueuedMessageEditor(model: model, message: item, context: context) { [weak host] in
            guard let host, let navigation = host.navigationController, navigation.topViewController === host else { return }
            navigation.popViewController(animated: true)
        }
        host.title = L10n.text("编辑排队消息")
        navigationController?.pushViewController(host, animated: true)
    }

    private var cannotWithdraw: String? {
        let state = model.composerState
        if !model.composer.canEditTarget || state.composerPending == true || state.targetPending == true ||
            state.composerUnbound == true || !model.composer.attachmentImports.isEmpty {
            return L10n.text("输入尚未同步，可继续编辑")
        }
        return model.composer.composerFailure
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard let follow = model.presentedFollowUp, let index = follow.queue.firstIndex(where: { "item:" + $0.id == id }) else { return [] }
        let item = follow.queue[index]
        let context = item.editContext
        let editIssue = queueActionIssue(item.actions.edit)
        let steerIssue = queueActionIssue(item.actions.steer)

        // A menu can stay open across refreshes. Actions forward the review captured here;
        // only moves compare the message id order before sending that review back to the core.
        func action(_ title: String, _ symbol: String?, issue: String? = nil, destructive: Bool = false,
                    perform: @escaping (ConversationQueueController) -> Void) -> UIAction {
            let reason = idle ? issue : L10n.text("请等待当前操作完成")
            return UIAction(title: title, subtitle: reason, image: symbol.flatMap { UIImage(systemName: $0) },
                            attributes: reason != nil ? .disabled : destructive ? .destructive : []) { [weak self] _ in
                guard let self else { return }
                guard idle else {
                    model.failure = L10n.text("请等待当前操作完成")
                    return
                }
                perform(self)
            }
        }

        func move(_ title: String, to destination: Int) -> UIAction? {
            guard index != destination, let review = follow.moveReview(from: index, to: destination) else { return nil }
            return action(title, nil, issue: queueMoveIssue(review)) { list in
                guard list.model.presentedFollowUp?.queue.map(\.id) == follow.queue.map(\.id) else {
                    list.model.failure = L10n.text("队列顺序已变化，请核对最新队列。")
                    return
                }
                list.model.changeQueue(.move(id: item.id, index: review.operationIndex, expectedRevision: review.expectedRevision),
                                      source: "移动排队消息", message: item.id)
            }
        }
        let front = item.actions.moves.first { $0.operationIndex == 0 }
        let moves = [
            front.flatMap { index > Int($0.rowIndex) + 1 ? move(L10n.text("移到最前"), to: Int($0.rowIndex)) : nil },
            move(L10n.text("上移"), to: index - 1),
            move(L10n.text("下移"), to: index + 1)
        ].compactMap { $0 }
        let order = moves.isEmpty ? nil : UIMenu(title: L10n.text("调整顺序"), image: UIImage(systemName: "line.3.horizontal"), children: moves)
        let commands: [UIMenuElement?] = [
            action(L10n.text("编辑…"), "pencil", issue: editIssue) { list in
                if let context { list.edit(item, context) }
            },
            action(L10n.text("插入本轮（沿用本轮模型）"), "arrow.turn.up.left", issue: steerIssue) { list in
                list.model.changeQueue(.steer(id: item.id, expectedRevision: item.actions.steer.expectedRevision), source: "插入本轮", message: item.id)
            },
            order,
            action(L10n.text("撤回到输入框"), "arrow.uturn.backward", issue: queueActionIssue(item.actions.withdraw) ?? cannotWithdraw) { list in
                guard let revision = item.actions.withdraw.expectedRevision else {
                    list.model.failure = L10n.text("此操作当前不可用")
                    return
                }
                let withdraw = { [weak list] in
                    guard let list else { return }
                    guard list.idle else {
                        list.model.failure = L10n.text("请等待当前操作完成")
                        return
                    }
                    if let problem = list.cannotWithdraw {
                        list.model.failure = problem
                        return
                    }
                    list.model.changeQueue(.withdraw(id: item.id, expectedRevision: revision), source: "撤回", message: item.id) { [weak list] in
                        list?.dismiss(animated: true)
                    }
                }
                if list.model.composer.hasInput {
                    list.confirm(L10n.text("撤回到输入框"), message: L10n.text("当前输入会保留为草稿。撤回后将显示这条消息和排队时的执行设置。"),
                                 action: L10n.text("撤回"), perform: withdraw)
                } else { withdraw() }
            },
            action(L10n.text("删除"), "trash", issue: queueActionIssue(item.actions.remove), destructive: true) { list in
                list.confirm(L10n.text("删除这条排队消息？"), message: item.text, action: L10n.text("删除")) { [weak list] in
                    guard let list else { return }
                    if let current = list.model.presentedFollowUp?.queue.first(where: { $0.id == item.id }),
                       current.text != item.text || current.attachments != item.attachments ||
                        current.editContext?.revision != item.editContext?.revision {
                        list.model.failure = L10n.text("这条消息的正文、附件或版本已变化，请重新核对队列。")
                        return
                    }
                    list.model.changeQueue(.remove(id: item.id, expectedRevision: item.actions.remove.expectedRevision), source: "移除排队消息", message: item.id)
                }
            }
        ]
        return commands.compactMap { $0 }
    }
}

private extension ConversationModel {
    func queuedChoice(_ context: QueuedMessageEditContext) -> String {
        let name: String
        if let model = runtimeModelEntry(selection: context.selection, models: composer.catalog.models(for: context.runtimeId) ?? []) {
            name = model.name
        } else if case .native(_, let id) = context.selection { name = id }
        else { name = L10n.text("原排队模型") }
        return L10n.text("排队时的模型：{value}", name)
    }
}

private struct QueuedMessageEditor: View {
    @ObservedObject var model: ConversationModel
    let message: QueuedMessage
    let context: QueuedMessageEditContext
    let saved: () -> Void
    @State private var text: String
    @State private var retained: [Int]

    init(model: ConversationModel, message: QueuedMessage, context: QueuedMessageEditContext, saved: @escaping () -> Void) {
        self.model = model
        self.message = message
        self.context = context
        self.saved = saved
        _text = State(initialValue: message.text)
        _retained = State(initialValue: Array(message.attachments.indices))
    }

    private var issue: String? {
        guard let follow = model.presentedFollowUp, let item = follow.queue.first(where: { $0.id == message.id }),
              item.actions.edit.enabled else { return L10n.text("这条消息已开始发送或已离开队列。你仍可复制修改后的内容。") }
        return item.editContext?.revision == context.revision ? nil : L10n.text("这条消息已在另一处修改。请重新打开编辑，当前内容仍可复制。")
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text(model.queuedChoice(context)).font(.footnote).foregroundStyle(.secondary)
                TextEditor(text: $text).frame(minHeight: 180).padding(6)
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color(.separator)))
                    .accessibilityLabel(L10n.text("排队消息"))
                ForEach(retained, id: \.self) { index in
                    let name = message.attachments[index].replacingOccurrences(of: "\\", with: "/").split(separator: "/").last.map(String.init) ?? ""
                    HStack {
                        Label(name, systemImage: "paperclip")
                        Spacer()
                        Button { retained.removeAll { $0 == index } } label: { Image(systemName: "xmark.circle") }
                            .accessibilityLabel(L10n.text("移除附件 {value}", name))
                    }
                }
                if let problem = issue ?? model.failure { FailureView(text: problem) }
                let saving = model.queueChanges.contains(message.id)
                Button {
                    guard issue == nil, !saving else { return }
                    let turn = ComposedTurn(text: text, effort: context.effort, permissionMode: context.permissionMode, attachments: [])
                    model.changeQueue(.replace(id: message.id, expectedRevision: context.revision, targetRuntimeId: context.runtimeId,
                                               selection: context.selection, retainedAttachments: retained.map(UInt32.init), turn: turn),
                                      source: "编辑排队消息", message: message.id, onSaved: saved)
                } label: {
                    if saving { ProgressView().controlSize(.small) } else { Text(L10n.text("保存修改")) }
                }
                .buttonStyle(.borderedProminent)
                .disabled(issue != nil || saving || model.busy || (text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && retained.isEmpty))
            }.padding(20).disabled(model.busy || model.queueChanges.contains(message.id))
        }
    }
}
