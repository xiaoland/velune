import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    func isShowingConversation(_ id: String) -> Bool { isShowingConversation(id, keyWindow: NSApp.keyWindow, active: NSApp.isActive) }
    func isShowingConversation(_ id: String, keyWindow: NSWindow?, active: Bool) -> Bool {
        guard active, let keyWindow,
              let owner = ConversationWindowModel.owning(window: keyWindow)
                ?? ConversationWindowModel.owning(detached: keyWindow)
                ?? keyWindow.sheetParent.flatMap({ ConversationWindowModel.owning(window: $0) }),
              owner.canShow(self) else { return false }
        guard let visible = owner.visibleConversation else { return false }
        return visible.store.device === self && visible.store.loadedConversationID == id
    }
    func showConversation(_ id: String) {
        if let window = ConversationWindowModel.openNotificationConversation(id, application: self) {
            window.window?.deminiaturize(nil)
            window.window?.makeKeyAndOrderFront(nil)
            window.focusNotificationTarget(id)
        } else if let open = openConversationWindow ?? DeviceHub.shared?.openWorkspaceWindow {
            open(.notification(id, device: peerID))
        }
    }
    func nativeOpenDisabledReason(_ conversation: Conversation, contextRuntimeID: String? = nil) -> String? {
        guard transport?.isRemote != true else { return L10n.text("请在此会话所属的设备上打开。") }
        guard transport != nil else { return L10n.text("暂时无法访问会话所在的设备。") }
        guard !isShuttingDown else { return L10n.text("Velune 正在关闭。") }
        guard conversation.parentConversationID == nil else { return L10n.text("请在父会话中查看此子代理。") }
        let runtimeID: String
        if conversation.id.hasPrefix("logical:") {
            guard let contextRuntimeID else { return nil }
            runtimeID = contextRuntimeID
        } else {
            runtimeID = conversation.runtimeID
        }
        guard let runtime = runtimeInstances.first(where: { $0.id == runtimeID }) else {
            return L10n.text("暂时找不到此会话的代理。")
        }
        if runtime.typeId == .cohub { return nil }
        switch location(ofAgent: runtimeID) {
        case .remote: return L10n.text("请在此会话的运行环境中打开原生界面。")
        case .unknown: return L10n.text("暂时无法确定此会话的运行环境。")
        case .local: break
        }
        if runtime.typeId == .acp,
           runtime.settings["nativeViewArgs"]?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty != false {
            return L10n.text("请先在代理设置中配置原生查看参数。")
        }
        return nil
    }

    func openNative(_ conversation: Conversation, contextRuntimeID: String? = nil) {
        guard let transport, nativeOpenDisabledReason(conversation, contextRuntimeID: contextRuntimeID) == nil else { return }
        performOnQueue { [weak self] in
            do {
                if let address = try transport.openNativeConversation(runtimeID: conversation.runtimeID, conversationID: conversation.id) {
                    DispatchQueue.main.async {
                        guard let url = URL(string: address), NSWorkspace.shared.open(url) else {
                            self?.recordProblem(L10n.text("无法打开原生会话网页"), source: L10n.text("在原生代理查看"))
                            return
                        }
                    }
                }
            } catch {
                DispatchQueue.main.async { self?.recordProblem(error, source: L10n.text("在原生代理查看")) }
            }
        }
    }
}
