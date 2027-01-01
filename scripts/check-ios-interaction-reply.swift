import Foundation

enum L10n {
    static func text(_ key: String) -> String { key }
}
struct InteractionAnswer: Equatable {}
enum RuntimeInteractionReply: Equatable {
    case answers(answers: [InteractionAnswer])
    case decision(optionId: String)
    case cancel
}

var failures = 0
func expect(_ condition: Bool, _ behavior: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(behavior)\n".utf8))
    }
}

@main
struct CheckIOSInteractionReply {
    static func main() {
        expect(InteractionReplyFlight(.answers(answers: [])).progressTitle(asynchronous: true) == "正在提交回答",
               "回答提问必须保持回答进度文案")
        expect(InteractionReplyFlight(.decision(optionId: "allow")).progressTitle(asynchronous: false) == "正在提交决定",
               "审批决定必须使用决定进度文案")
        let ignore = InteractionReplyFlight(.cancel)
        expect(ignore.progressTitle(asynchronous: true) == "正在忽略提问",
               "异步提问的忽略不得显示为正在提交回答")
        expect(ignore.progressTitle(asynchronous: false) == "正在取消请求",
               "同步请求的取消必须区别于忽略提问")
        expect(ignore.hidesCard(asynchronous: true, failure: nil),
               "异步提问开始忽略后应立即收起卡片")
        expect(!ignore.hidesCard(asynchronous: true, failure: "network"),
               "忽略失败后原卡片必须恢复并显示原因")
        expect(!ignore.hidesCard(asynchronous: false, failure: nil),
               "同步请求不能在传输期间假装已经关闭")
        expect(!InteractionReplyFlight(.answers(answers: [])).hidesCard(asynchronous: true, failure: nil),
               "提交回答不能在服务确认前假装已经关闭")
        if failures != 0 { exit(1) }
        print("PASS iOS interaction reply flight")
    }
}
