import SwiftUI
import UIKit

/// The composer owns a local message and a row-bound model, independent of
/// the workspace tab's selection and shared draft content.
@MainActor
final class SidebarQuickActions: UIHostingController<SidebarQuickActionForm> {
    private init(model: ConversationModel, browser: ConversationBrowserModel, deviceName: String) {
        super.init(rootView: SidebarQuickActionForm(model: model, browser: browser, deviceName: deviceName))
        rootView.close = { [weak self] in self?.dismiss(animated: true) }
        title = model.target.title
        navigationItem.rightBarButtonItem = UIBarButtonItem.done(UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
    }

    required dynamic init?(coder: NSCoder) { fatalError() }

    static func items(for row: DeviceRow, available: Set<ConversationMenuAction>,
                      client: RemoteClient, deviceName: String, from host: UIViewController) -> ConversationMenu.Items {
        let target = row.target
        @MainActor func makeModel() -> ConversationModel {
            let model = ConversationModel(client: client, target: target)
            model.problemContext = L10n.text("{0}（{1}）", target.title, deviceName)
            return model
        }
        @MainActor func openModel() async -> ConversationModel? {
            guard await row.browser.menuRow(for: target) != nil else { return nil }
            let model = makeModel()
            await model.open()
            return model
        }
        var actions: ConversationMenu.Items = [:]
        if available.contains(.temporaryMessage) {
            actions[.temporaryMessage] = UIAction(title: L10n.text("发送临时消息…"), image: UIImage(systemName: "paperplane")) { [weak host] _ in
                Task {
                    guard let host, let listed = await row.browser.menuRow(for: target), !listed.archived,
                          let snapshot = try? await client.openTranscript(.init(listed.conversation, peer: row.peer), for: .quickActions),
                          host.presentedViewController == nil else { return }
                    guard snapshot.actions.canSend || snapshot.followUp.canQueue else {
                        unavailable(makeModel(), from: host)
                        return
                    }
                    let page = SidebarQuickActions(model: makeModel(), browser: row.browser, deviceName: deviceName)
                    let navigation = UINavigationController(rootViewController: page)
                    navigation.modalPresentationStyle = .formSheet
                    host.present(navigation, animated: true)
                }
            }
        }
        if available.contains(.resume) {
            actions[.resume] = UIAction(title: L10n.text("继续"), image: UIImage(systemName: "play")) { [weak host] _ in
                Task {
                    guard let model = await openModel() else { return }
                    if model.canResume { model.resume() }
                    else if let host { unavailable(model, from: host) }
                }
            }
        }
        if available.contains(.stopBackground) {
            actions[.stopBackground] = UIAction(title: L10n.text("停止全部后台工作…"), image: UIImage(systemName: "stop.circle"),
                                                 attributes: .destructive) { [weak host] _ in
                ConversationMenu.presentConfirmation(from: host, title: L10n.text("停止全部后台工作？"), message: target.title,
                                                    action: L10n.text("停止")) {
                    Task {
                        guard let model = await openModel() else { return }
                        if model.snapshot?.followUp.canStopSubAgents == true { model.stopSubAgents() }
                        else if let host { unavailable(model, from: host) }
                    }
                }
            }
        }
        return actions
    }

    private static func unavailable(_ model: ConversationModel, from host: UIViewController) {
        let message = model.failure ?? model.composer.composerFailure ?? L10n.text("此会话目前没有可用的快捷操作。")
        let alert = UIAlertController(title: model.title, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("完成"), style: .cancel))
        host.present(alert, animated: true)
    }
}

struct SidebarQuickActionForm: View {
    @ObservedObject var model: ConversationModel
    let browser: ConversationBrowserModel
    let deviceName: String
    var close: () -> Void = {}
    @State private var text = ""

    var body: some View {
        let preparing = model.loading || model.composer.catalog.loading
        let failure = model.failure ?? model.composer.composerFailure
        Form {
            if preparing { ProgressView(L10n.text("正在读取会话…")) }
            if let failure {
                Text(failure).foregroundStyle(.secondary)
                if model.snapshot == nil { Button(L10n.text("重试")) { Task { await load() } } }
            }
            if model.canSendTemporaryMessage || !text.isEmpty {
                Section(L10n.text("发送临时消息")) {
                    TextEditor(text: $text)
                        .frame(minHeight: 120)
                        .accessibilityLabel(L10n.text("输入消息"))
                    Button(model.snapshot?.followUp.canQueue == true ? L10n.text("排队") : L10n.text("发送")) {
                        model.sendTemporaryMessage(text, delivered: close)
                    }
                    .disabled(!model.canSendTemporaryMessage || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .keyboardShortcut(.return, modifiers: .command)
                }
            }
            if model.snapshot != nil, !preparing, !model.canSendTemporaryMessage, !model.busy, text.isEmpty, failure == nil {
                Text(L10n.text("此会话目前没有可用的快捷操作。")).foregroundStyle(.secondary)
            }
        }
        .safeAreaInset(edge: .top, alignment: .leading) {
            Text(deviceName).font(.subheadline).foregroundStyle(.secondary).padding(.horizontal, 20)
        }
        .task {
            await load()
            guard !Task.isCancelled else { return }
            let changes = WorkspaceChangeFeed { [weak model] _ in model.map { [$0] } ?? [] }
            await changes.follow([browser])
        }
    }

    private func load() async {
        await model.open()
        if model.snapshot != nil { await model.composer.loadModels() }
    }
}

extension WorkspaceController {
    func sessionCompanionItems(for row: DeviceRow, available: Set<ConversationMenuAction>,
                               from host: UIViewController) -> ConversationMenu.Items {
        var items = SidebarQuickActions.items(for: row, available: available, client: windowStore.client,
                                                   deviceName: windowStore.directory.deviceName(row.peer), from: host)
        if let side = row.browser.sideChats[row.listed.conversation.id] {
            if available.contains(.sideChat) {
                items[.sideChat] = UIAction(title: L10n.text("打开侧聊"), image: SideChatIcon.image) { [weak self, weak host] _ in
                    guard let self, let host, row.browser.sideChats[side.parentConversationId]?.sideChatId == side.sideChatId else { return }
                    presentSideChat(side, row: row, from: host)
                }
            }
            if available.contains(.endSideChat) { items[.endSideChat] = endSideChatAction(side, row: row, from: host) }
        }
        return items
    }

    func presentSideChat(_ side: SideChatActivity, row: DeviceRow, from host: UIViewController) {
        guard host.presentedViewController == nil else { return }
        if let pane = (host as? WorkspaceViewController)?.focusedConversation,
           pane.model.target == row.target, pane.canOpenSideChat, pane.splitViewController?.isCollapsed == false {
            pane.openSideChat()
            return
        }
        let chat = SideChatViewController(peer: row.peer, parent: side.parentConversationId, title: row.target.title,
                                          runtime: side.runtimeId, choice: side.choice, existingID: side.sideChatId, workspace: self)
        let navigation = WorkspacePanelNavigation(root: chat, detents: [.large()])
        chat.close = { [weak navigation, weak chat] in
            chat?.end()
            navigation?.dismiss(animated: true)
        }
        navigation.onDismiss = { [weak chat] in chat?.end() }
        host.present(navigation, animated: true)
    }

    func endSideChatAction(_ side: SideChatActivity, row: DeviceRow, from host: UIViewController) -> UIAction {
        UIAction(title: L10n.text("结束并删除侧聊…"), image: UIImage(systemName: "trash"), attributes: .destructive) { [weak host] _ in
            ConversationMenu.presentConfirmation(
                from: host, title: L10n.text("结束并删除侧聊？"),
                message: L10n.text("所有设备上的这段侧聊都将结束，临时消息会被删除。主会话不受影响。"),
                action: L10n.text("结束并删除侧聊")
            ) {
                guard row.browser.isAvailable(), row.browser.sideChats[side.parentConversationId]?.sideChatId == side.sideChatId else { return }
                Task {
                    let work = await ProblemStore.shared.begin()
                    do {
                        try await row.browser.client.application(row.peer, operation: .cancel) { try $0.closeSideChat(sideChatId: side.sideChatId) }
                        ProblemStore.shared.recover(key: "close-side-chat:" + side.sideChatId, origin: .device(row.peer), work: work)
                    } catch { ProblemStore.shared.record(error, source: "结束并删除侧聊", origin: .device(row.peer), work: work, key: "close-side-chat:" + side.sideChatId) }
                }
            }
        }
    }
}
