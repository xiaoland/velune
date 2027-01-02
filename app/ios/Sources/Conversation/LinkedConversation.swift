import SwiftUI
import UIKit

enum LinkedOpening {
    case current, tab, preview, window
}

@MainActor
struct LinkedOrigin {
    let model: ConversationModel
    let tab: WorkspaceTab
}

@MainActor
extension WorkspaceController {
    func linkedOrigin(_ source: ConversationModel) -> LinkedOrigin? {
        guard let tab = windowStore.layout.groups.compactMap(\.shown).first(where: { windowStore.existingModel($0.target) === source }) else { return nil }
        return LinkedOrigin(model: source, tab: tab)
    }

    func linkedActions(_ id: String, from origin: LinkedOrigin, presenter: UIViewController) -> [UIAction] {
        var choices: [(String, String, LinkedOpening)] = [
            (L10n.text("在当前标签页中打开"), "arrow.turn.down.right", .current),
            (L10n.text("在新标签页中打开"), "plus.rectangle", .tab),
            (L10n.text("预览会话"), "eye", .preview),
        ]
        if supportsMultipleWindows, openWindow != nil {
            choices.append((L10n.text("在新窗口中打开"), "macwindow.badge.plus", .window))
        }
        return choices.map { title, symbol, placement in
            UIAction(title: title, image: UIImage(systemName: symbol)) { [weak self, weak presenter] _ in
                self?.openLinked(id, opening: placement, from: origin, presenter: presenter)
            }
        }
    }

    func openLinked(_ id: String, opening: LinkedOpening, from origin: LinkedOrigin,
                    presenter: UIViewController? = nil, focusInteraction: Bool = false) {
        let source = origin.model
        let snapshot = source.snapshot
        let child = snapshot?.subAgents.first { $0.conversationId == id }
        let native = child != nil || snapshot?.conversation.parentConversationId == id
        let otherPeers = native ? [] : lists.browsers.filter { !$0.isPreview && $0.peer != source.peer }
        Task { [weak self, weak presenter] in
            guard let self else { return }
            let work = await ProblemStore.shared.begin()
            do {
                let target = try await resolveLinked(id, peer: source.peer, title: child?.title, alternatives: otherPeers)
                ProblemStore.shared.recover(key: "linked-conversation:" + id, origin: .device(source.peer), work: work)
                if opening == .window {
                    openInNewWindow(target)
                    return
                }
                guard windowStore.layout.groups.contains(where: { group in group.tabs.contains { $0.id == origin.tab.id && $0.target == origin.tab.target } }) else { return }
                if opening == .preview {
                    guard let presenter, presenter.viewIfLoaded?.window != nil else { return }
                    let preview = LinkedPreview(target: target, controller: self)
                    let sheet = WorkspacePanelNavigation(root: preview)
                    presenter.present(sheet, animated: true)
                    return
                }
                windowStore.mutate {
                    $0.select(tab: origin.tab.id)
                    $0.open(target, opening == .tab ? .newTab : .current)
                }
                if focusInteraction { interactionFocus = target }
            } catch { browser(for: source)?.report(error, "打开关联代理", work: work, key: "linked-conversation:" + id) }
        }
    }

    private func resolveLinked(_ id: String, peer: String, title: String?,
                               alternatives: [ConversationBrowserModel]) async throws -> ConversationTarget {
        let listed = try await windowStore.client.application(peer, operation: .conversationRead) {
            try $0.findConversation(conversationId: id)
        }
        if let listed {
            var target = ConversationTarget(listed, peer: peer)
            if let title = title?.nonEmpty { target.title = title }
            return target
        }
        let indexed = alternatives.compactMap { browser in browser.listed(id).map { ConversationTarget($0, peer: browser.peer) } }
        if indexed.count == 1, let target = indexed.first { return target }
        throw MobileError.missingConversation
    }
}

@MainActor
private final class LinkedPreview: UIViewController {
    private let model: ConversationModel
    private let transcript: TranscriptViewController
    private var read: Task<Void, Never>?

    init(target: ConversationTarget, controller: WorkspaceController) {
        model = ConversationModel(client: controller.windowStore.client, target: target)
        transcript = TranscriptViewController(model: model, controller: controller, readOnly: true)
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.title = model.title
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        addChild(transcript)
        let content = transcript.view!
        content.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            content.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            content.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])
        transcript.didMove(toParent: self)
        read = Task { [weak self, model] in
            defer { model.loading = false }
            guard let address = model.target.address else { return }
            let work = await ProblemStore.shared.begin()
            do {
                let snapshot = try await model.client.fullTranscript(address)
                try Task.checkCancellation()
                model.merge(snapshot)
                ProblemStore.shared.recover(key: "preview-conversation", origin: .conversation(model.target), work: work)
                self?.navigationItem.title = model.title
            } catch where !Task.isCancelled { model.report(error, source: "预览会话", work: work, key: "preview-conversation") }
            catch {}
        }
    }

    deinit { read?.cancel() }
}
