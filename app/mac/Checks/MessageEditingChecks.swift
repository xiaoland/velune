#if VELUNE_DEV_CHECKS
import Foundation
import VeluneBindings

extension MessageEdit.Source {
    static func fixture(device: DeviceStore, snapshot: ConversationSnapshot, message: DeliveredMessage,
                        revision: String = "preview", allowsReplacement: Bool = true) -> Self {
        var value = snapshot
        value.messages = [message]
        value.followUp.editable = [.init(messageId: message.id, inPlace: allowsReplacement, revision: revision)]
        return Self(device: device, snapshot: value, messageID: message.id)!
    }
}

func checkMessageEditHistory() {
    var history = MessageEditHistory(revision: "original")
    precondition(history.attempt("original", placement: .inPlace) == .submit(revision: "original"))
    history.beginRefresh(for: .inPlace)
    precondition(history.attempt("original", placement: .inPlace) == .wait)
    history.finishRefresh(.editable(revision: "first"))
    precondition(history.attempt("first", placement: .inPlace) == .wait)
    history.observeProjection(revision: "original", placement: .inPlace)
    precondition(history.isRefreshing, "重读回执先到时不能在编辑器里放行旧版本")
    history.observeProjection(revision: "first", placement: .inPlace)
    precondition(history.isAwaitingConfirmation("first", placement: .inPlace))
    precondition(!history.isAwaitingConfirmation("second", placement: .inPlace))
    precondition(history.attempt("second", placement: .inPlace) == .submit(revision: "original"),
                 "重读期间又有更新，回执不能授权覆盖更新后的内容")
    precondition(history.attempt("second", placement: .inPlace) == .submit(revision: "original"))
    precondition(history.attempt("second", placement: .fork) == .submit(revision: "original"),
                 "失败后切换继续方式不能沿用上次提交的确认")
    history.beginRefresh(for: .fork)
    history.finishRefresh(.unavailable)
    precondition(!history.isRefreshing && !history.isAwaitingConfirmation("second", placement: .fork))
    history.beginRefresh(for: .fork)
    history.finishRefresh(.failed("offline"))
    precondition(!history.isRefreshing && history.attempt("second", placement: .fork) == .submit(revision: "original"))
}

extension MessageEditingSession {
    func prepareVisualCheckState(_ state: String) {
        guard store.isPreview, CommandLine.arguments.contains("--check-editor-visual") ||
                CommandLine.arguments.contains("--experience-message-editor-offscreen") else {
            FileHandle.standardError.write(Data("编辑器投影检查只允许合成预览入口。\n".utf8))
            exit(2)
        }
        if ["history-changed", "failure-target-changed"].contains(state) { setVisualCheckHistoryChanged() }
        if state.hasPrefix("busy") { setVisualCheckSubmitting() }
        if state.hasPrefix("failure") { setVisualCheckFailure("提交失败：连接已中断，编辑内容仍保留。请核对会话结果后重试。\n" + String(repeating: "远端暂时不可达；本次修改尚未得到确认。", count: 4)) }
        if state == "failure-target-changed" {
            setVisualCheckFailure("原生历史已执行回退，但尚未发送替换消息。编辑副本仍保留；请核对原会话后再决定下一步。\n" + String(repeating: "这是不能被目标变化提示遮住的真实失败详情。", count: 4))
        }
    }
}
#endif
