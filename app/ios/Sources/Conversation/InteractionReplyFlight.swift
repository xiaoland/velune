import Foundation

enum InteractionReplyFlight: Equatable {
    case answers, decision, cancel

    init(_ reply: RuntimeInteractionReply) {
        switch reply {
        case .answers: self = .answers
        case .decision: self = .decision
        case .cancel: self = .cancel
        }
    }

    func progressTitle(asynchronous: Bool) -> String {
        switch self {
        case .answers: L10n.text("正在提交回答")
        case .decision: L10n.text("正在提交决定")
        case .cancel: asynchronous ? L10n.text("正在忽略提问") : L10n.text("正在取消请求")
        }
    }

    func hidesCard(asynchronous: Bool, failure: String?) -> Bool {
        asynchronous && self == .cancel && failure == nil
    }
}
