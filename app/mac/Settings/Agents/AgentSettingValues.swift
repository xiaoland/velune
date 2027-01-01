import AppKit

extension RuntimeEditorController.Page {
    var inspectorTitle: String {
        switch self {
        case .directories: L10n.text("配置与会话")
        case .launch: L10n.text("启动选项")
        case .account: L10n.text("账户")
        default: title
        }
    }
}

extension HarnessEditorDraft.HomeChoice {
    var inspectorTitle: String {
        switch self {
        case .inherit: L10n.text("当前用户")
        case .existing: L10n.text("自定义")
        case .managed: L10n.text("Velune 管理")
        }
    }
}
