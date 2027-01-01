import AppKit
import Combine
import VeluneBindings

struct SideChatTarget: Sendable {
    enum Opening: Sendable {
        case create(NextTurn)
        case resume(id: String, runtimeID: String)
    }

    let source: ConversationAddress
    let title: String
    let opening: Opening
    let choice: TurnChoice

    init(source: ConversationAddress, title: String, opening: Opening, choice: TurnChoice = TurnChoice()) {
        self.source = source
        self.title = title
        self.opening = opening
        self.choice = choice
    }

    var runtimeID: String {
        switch opening {
        case .create(let turn): turn.runtimeId
        case .resume(_, let runtimeID): runtimeID
        }
    }

    var nextTurn: NextTurn? {
        if case .create(let turn) = opening { return turn }
        return nil
    }

    var initialChoice: TurnChoice {
        TurnChoice(model: nextTurn?.model ?? choice.model, effort: choice.effort, permissionMode: choice.permissionMode)
    }
}

enum SideChatPresentation: String, Codable, CaseIterable {
    case split, sheet
    var title: String { self == .split ? L10n.text("拆分显示") : L10n.text("浮层显示") }
}

extension ConversationWindowModel {
    func confirmEndSideChat(_ side: SideChatActivity, on device: DeviceStore) {
        guard let window, let transport = device.transport else { return }
        let alert = NSAlert()
        alert.messageText = L10n.text("结束并删除侧聊？")
        alert.informativeText = L10n.text("所有设备上的这段侧聊都将结束，临时消息会被删除。主会话不受影响。")
        alert.addButton(withTitle: L10n.text("取消"))
        alert.addButton(withTitle: L10n.text("结束并删除侧聊")).hasDestructiveAction = true
        alert.beginSheetModal(for: window) { response in
            guard response == .alertSecondButtonReturn,
                  device.sideChats[side.parentConversationId]?.sideChatId == side.sideChatId else { return }
            device.performOnQueue {
                do { try transport.closeSideChat(sideChatID: side.sideChatId) }
                catch { DispatchQueue.main.async { device.recordProblem(error, source: L10n.text("结束并删除侧聊")) } }
            }
        }
    }

    static func dismissSideChat(_ id: String, on device: DeviceStore) {
        for window in liveWindows {
            for tab in window.conversationTabs where tab.store.device === device && tab.store.isSideChat && tab.store.loadedConversationID == id {
                if window.sheetTab === tab { window.closeSheet() }
                else { window.closeTab(tab.id) }
            }
        }
    }

    var sideChatPresentation: SideChatPresentation {
        get { tools.sideChatPresentation ?? .split }
        set {
            guard sideChatPresentation != newValue else { return }
            let side = commandTab.store.isSideChat ? commandTab : conversationTabs.first { $0.store.isSideChat }
            tools.sideChatPresentation = newValue
            if let side { presentSideChat(side, as: newValue) }
            application.objectWillChange.send()
        }
    }

    static func setSideChatPresentation(_ value: SideChatPresentation, application: DeviceStore) {
        var remembered = application.rememberedToolLayout.layout
        remembered.sideChatPresentation = value
        application.rememberedToolLayout.remember(remembered)
    }
}
