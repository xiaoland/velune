#if DEBUG
import Foundation

extension PreviewData {
    /// The panel shows exactly what the host sent: its record path stays copyable with the record size appended for display.
    static func validateSessionInfo() async {
        let path = "/host-only/.claude/projects/check/native.jsonl"
        func row(_ id: String, _ value: SessionInfoValue, copy: String?) -> SessionInfoRow {
            SessionInfoRow(id: id, label: LocalizedText(template: id, args: []), value: value, copyText: copy)
        }
        let host = SessionInfo(conversationId: "check", sections: [SessionInfoSection(
            id: "identity", title: LocalizedText(template: "标识与记录", args: []),
            rows: [row("identity.path", .text(text: path + " (3 MB)"), copy: path)])])
        let model = SessionInfoModel(fetch: { host })
        precondition(model.info == nil, "读取完成前不能显示任何行")
        await model.load()
        let all = (model.info?.sections ?? []).flatMap(\.rows).map(SessionInfoRowDisplay.init)
        precondition(all.first { $0.id == "identity.path" }?.copy == path, "宿主的原生记录路径必须原样可复制")
        // A host announcement replaces what is shown in place: the second read is the changed projection.
        var reads = 0
        let live = SessionInfoModel(fetch: {
            reads += 1
            return SessionInfo(conversationId: "check", sections: [SessionInfoSection(
                id: "usage", title: LocalizedText(template: "用量", args: []),
                rows: [row("usage.output", .text(text: "\(reads)"), copy: "\(reads)")])])
        }, announced: { cursor in cursor == 0 ? 1 : nil })
        await live.load()
        precondition(reads == 2 && live.info?.sections.first?.rows.first?.copyText == "2", "宿主发布变化后必须原地刷新")
        print("PASS iOS session info shows the host projection")
    }
}
#endif
