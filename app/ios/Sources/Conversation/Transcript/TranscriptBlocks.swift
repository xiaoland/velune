import Foundation

/// Rendering and search consume the same core-projected reply range.
func transcriptBlocks(_ message: DeliveredMessage, reply: TranscriptBlockRange?) -> [DeliveredBlock] {
    reply?.blocks(in: message) ?? message.blocks
}

// Most tool titles are provider names or commands. Translate only the runtime’s own labels.
func transcriptToolTitle(_ title: String) -> String {
    switch title {
    case "工具", "工具操作", "命令执行", "文件修改", "工具调用", "任务通知", "工具结果":
        return L10n.text(title)
    default:
        return title.hasPrefix("本地命令：") ? L10n.diagnostic(title) : title
    }
}

// The runtime supplies a status line followed by the native summary, if any.
func contextCompactionParts(_ text: String) -> (status: String, detail: String?) {
    guard let newline = text.firstIndex(where: \.isNewline) else { return (text, nil) }
    let detail = String(text[text.index(after: newline)...].drop(while: \.isNewline))
    guard !detail.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return (text, nil) }
    return (String(text[..<newline]), detail)
}
