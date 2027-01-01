import VeluneBindings

struct ConversationControlCommand: Equatable, Sendable {
    enum Action: Sendable { case release, cancelRelease, resume }

    let address: ConversationAddress
    let runtimeID: String
    let action: Action
    let enabled: Bool

    init(_ state: ControlHandoff, address: ConversationAddress, runtimeID: String, enabled: Bool) {
        self.address = address
        self.runtimeID = runtimeID
        self.enabled = enabled
        action = switch state {
        case .canRelease: .release
        case .releasing: .cancelRelease
        case .released: .resume
        }
    }

    var title: String {
        switch action {
        case .release: L10n.text("释放会话控制权")
        case .cancelRelease: L10n.text("取消交接")
        case .resume: L10n.text("恢复 Velune 执行")
        }
    }
}
