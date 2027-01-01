import SwiftUI
import UIKit

enum ConversationAccessoriesLayout {
    /// One vertical rhythm around and inside the bottom accessory strip, so
    /// requests, failures, approvals and queue rows do not each improvise it.
    static let verticalSpacing: CGFloat = 12
}

/// Lives in the reading pane even when the composer moves into a dock.
@MainActor
final class ConversationAccessories: UIViewController {
    private let model: ConversationModel
    private let workspace: WorkspaceController
    private let scroll = UIScrollView()
    private let stack = UIStackView()
    private let card = UIHostingController<ConversationRequestCard?>(rootView: nil)
    private let status = UIHostingController<RuntimeRecoveryView?>(rootView: nil)
    private let manualRefresh = UIHostingController<ManualTranscriptRefreshView?>(rootView: nil)
    private let linked = UIButton(type: .system)
    private let queue = UIButton(type: .system)
    private var shownStatus: ConversationStatus?
    private var dismissed: ConversationStatus.Notice?
    private var shownQueue: QueueSummary?
    private var shownRequest: RequestDisplay?
    private weak var selected: ConversationRequest?
    private var linkedID: String?
    private struct RequestDisplay: Equatable {
        let id: ObjectIdentifier
        let remaining: Int
        let busy: Bool
    }

    init(model: ConversationModel, workspace: WorkspaceController) {
        self.model = model
        self.workspace = workspace
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = scroll
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.keyboardDismissMode = .interactive
        stack.axis = .vertical
        stack.spacing = ConversationAccessoriesLayout.verticalSpacing
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        let content = scroll.contentLayoutGuide
        let fit = scroll.heightAnchor.constraint(equalTo: stack.heightAnchor)
        fit.priority = .defaultHigh - 1
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            stack.topAnchor.constraint(equalTo: content.topAnchor),
            stack.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor),
            fit,
        ])
        embed(card)
        stack.addArrangedSubview(linked)
        embed(status)
        embed(manualRefresh)
        stack.addArrangedSubview(queue)
        for button in [linked, queue] {
            button.isHidden = true
            button.isPointerInteractionEnabled = true
            button.contentHorizontalAlignment = .leading
        }
        queue.accessibilityIdentifier = "send-queue"
        queue.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            let list = ConversationQueueController(model: model)
            present(WorkspacePanelNavigation(root: list), animated: true)
        }, for: .touchUpInside)
        linked.addAction(UIAction { [weak self] _ in
            guard let self, let linkedID else { return }
            workspace.openLinked(linkedID, newWindow: false, from: model)
        }, for: .touchUpInside)
        linked.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak self] complete in
            guard let self, let linkedID, let origin = workspace.linkedOrigin(model) else { return complete([]) }
            complete(workspace.linkedActions(linkedID, from: origin, presenter: self))
        }])
    }

    private func embed<Content>(_ host: UIHostingController<Content>) {
        addChild(host)
        host.sizingOptions = .intrinsicContentSize
        host.safeAreaRegions = []
        host.view.backgroundColor = .clear
        host.view.isHidden = true
        host.view.setContentCompressionResistancePriority(.required - 1, for: .vertical)
        stack.addArrangedSubview(host.view)
        host.didMove(toParent: self)
    }

    func refresh() {
        let snapshot = model.snapshot
        let parentID = snapshot?.conversation.parentConversationId
        let visibleRequests = model.requests.filter { !$0.hiddenWhileSubmitting }
        let request = selected.flatMap { current in visibleRequests.first { $0 === current } } ?? visibleRequests.first
        selected = request
        let next = request.map {
            RequestDisplay(id: ObjectIdentifier($0), remaining: visibleRequests.count - 1,
                           busy: model.composer.discardingDraft)
        }
        if shownRequest != next {
            shownRequest = next
            card.view.isHidden = request == nil
            if let request, let next {
                card.rootView = ConversationRequestCard(request: request, remaining: next.remaining, busy: next.busy,
                    open: { [weak self] in self?.open(request) }, next: { [weak self] in self?.advance(after: request) },
                    reply: { [model] in model.reply(request, $0) })
            } else {
                card.rootView = nil
                if isFirstResponder { resignFirstResponder() }
            }
        }

        // The list also counts requests held by a child with a live reply channel.
        var link = request?.parentOnly == true ? nil : parentID
        if let snapshot, parentID == nil, request == nil {
            link = workspace.browser(for: model)?.active.first {
                $0.parentConversationId == snapshot.conversation.id && $0.needsAttention
            }?.conversationId
        }
        if linkedID != link {
            linkedID = link
            linked.isHidden = link == nil
            linked.configuration = configuration(title: parentID == nil ? L10n.text("查看子代理请求") : L10n.text("打开父会话"),
                                                 detail: nil, symbol: "arrow.turn.up.left")
        }
        updateStatus()
        let refreshState = model.manualRefresh
        manualRefresh.view.isHidden = refreshState == .idle
        manualRefresh.rootView = refreshState == .idle ? nil : ManualTranscriptRefreshView(state: refreshState)
        let summary = model.presentedFollowUp.flatMap { QueueSummary($0) }
        if shownQueue != summary {
            shownQueue = summary
            queue.isHidden = summary == nil
            if let summary {
                queue.configuration = configuration(title: summary.title, detail: summary.detail, symbol: summary.symbol)
            }
        }
        guard let target = workspace.interactionFocus, target == workspace.windowStore.selected, workspace.model === model,
              scroll.window != nil, !model.loading else { return }
        if request == nil, link == nil {
            // A cached transcript can precede the pending request on the live feed.
            if let id = target.conversation, workspace.browser(for: model)?.isWaiting(id) == true { return }
            workspace.interactionFocus = nil
            return
        }
        // Moving a docked editor can restore its first responder during the same pane render.
        DispatchQueue.main.async { [weak self] in
            guard let self, workspace.interactionFocus == target, workspace.model === model,
                  scroll.window != nil, becomeFirstResponder() else { return }
            workspace.interactionFocus = nil
            scroll.setContentOffset(.zero, animated: false)
            UIAccessibility.post(notification: .layoutChanged, argument: selected == nil ? linked : card.view)
        }
    }

    private func configuration(title: String, detail: String?, symbol: String) -> UIButton.Configuration {
        var config = UIButton.Configuration.tinted()
        config.title = title
        config.subtitle = detail
        config.titleLineBreakMode = .byTruncatingTail
        config.subtitleLineBreakMode = .byTruncatingTail
        config.image = UIImage(systemName: symbol)
        config.imagePadding = 10
        config.background.backgroundColor = .secondarySystemBackground
        config.cornerStyle = .medium
        return config
    }

    private func updateStatus() {
        var connection: String?
        let windowStore = workspace.windowStore
        if model.peer != "preview", windowStore.directory.state != nil, !windowStore.directory.isConnected(model.peer), !model.isNew {
            connection = L10n.text("执行设备{value}，远端可能仍在运行。", windowStore.directory.status(model.peer))
        }
        let state = ConversationStatus(model: model, connection: connection, dismissed: dismissed)
        let visible = state.notice != nil || state.recovery != nil ? state : nil
        guard shownStatus != visible else { return }
        shownStatus = visible
        status.view.isHidden = visible == nil
        status.rootView = visible.map { state in
            RuntimeRecoveryView(state: state, stop: { [model] in
                guard model.runtimeRecovery?.id == state.recovery?.id, model.runtimeRecovery?.active == true,
                      model.isRunning, !model.canForceEnd else { return }
                model.stop()
            }, reload: { [model] in model.requestReload() }, dismiss: { [weak self] in
                if state.prioritizesFailure, let id = state.recovery?.id, let model = self?.model {
                    Task { await model.dismissFailure(id) }
                } else {
                    self?.dismissed = state.notice
                    self?.updateStatus()
                }
            })
        }
    }

    private func advance(after request: ConversationRequest) {
        let visible = model.requests.filter { !$0.hiddenWhileSubmitting }
        guard let index = visible.firstIndex(where: { $0 === request }) else { return }
        selected = visible[(index + 1) % visible.count]
        refresh()
    }

    private func open(_ request: ConversationRequest) {
        guard model.requests.contains(where: { $0 === request }) else { return }
        if request.parentOnly, let id = model.snapshot?.conversation.parentConversationId {
            workspace.openLinked(id, newWindow: false, from: model)
            return
        }
        let form = ConversationRequestSheet(model: model, request: request) { [weak self] in self?.advance(after: request) }
        let sheet = UIHostingController(rootView: form)
        sheet.modalPresentationStyle = .pageSheet
        present(sheet, animated: true)
    }

    // Return only opens the review form. Approval always needs an explicit decision.
    override var canBecomeFirstResponder: Bool { selected != nil || linkedID != nil }
    override var keyCommands: [UIKeyCommand]? {
        isFirstResponder ? [UIKeyCommand(input: "\r", modifierFlags: [], action: #selector(review))] : nil
    }
    @objc private func review() {
        if let selected { open(selected) }
        else { linked.sendActions(for: .touchUpInside) }
    }
    @discardableResult
    override func becomeFirstResponder() -> Bool {
        guard super.becomeFirstResponder() else { return false }
        let target = selected == nil ? linked : card.view!
        target.layer.cornerRadius = 12
        target.layer.borderColor = view.tintColor.cgColor
        target.layer.borderWidth = 2
        return true
    }
    @discardableResult
    override func resignFirstResponder() -> Bool {
        guard super.resignFirstResponder() else { return false }
        card.view.layer.borderWidth = 0
        linked.layer.borderWidth = 0
        return true
    }
}
