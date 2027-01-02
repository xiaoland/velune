import VeluneBindings

struct ConversationControlCommand: Equatable, Sendable {
    enum Action: Sendable { case release, cancelRelease, resume, takeover }

    let address: ConversationAddress
    let runtimeID: String
    let action: Action
    private(set) var enabled: Bool
    let external: ExternalController?
    let method: TakeoverMethod?

    init(_ state: ControlHandoff, address: ConversationAddress, runtimeID: String, enabled: Bool) {
        self.address = address
        self.runtimeID = runtimeID
        self.enabled = enabled
        external = nil
        method = nil
        action = switch state {
        case .canRelease: .release
        case .releasing: .cancelRelease
        case .released: .resume
        }
    }

    init?(external: ExternalController, address: ConversationAddress, runtimeID: String, enabled: Bool) {
        guard let method = external.takeover.method else { return nil }
        self.method = method
        self.external = external
        self.address = address
        self.runtimeID = runtimeID
        self.enabled = enabled
        action = .takeover
    }

    func disabled() -> Self {
        var command = self
        command.enabled = false
        return command
    }

    var title: String {
        switch action {
        case .release: L10n.text("释放会话控制权")
        case .cancelRelease: L10n.text("取消交接")
        case .resume: L10n.text("恢复 Velune 执行")
        case .takeover: L10n.text("接管会话")
        }
    }
}
