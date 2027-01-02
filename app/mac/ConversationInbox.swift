import Foundation
import VeluneBindings

extension ConversationStatusGroup {
    static let priority: [Self] = [.attention, .running, .review, .idle]

    var stableID: String {
        switch self {
        case .attention: "attention"
        case .running: "running"
        case .review: "review"
        case .idle: "idle"
        }
    }

    var title: String {
        switch self {
        case .attention: L10n.text("需处理")
        case .running: L10n.text("进行中")
        case .review: L10n.text("待验收")
        case .idle: L10n.text("已读")
        }
    }

}
