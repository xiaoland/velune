#!/usr/bin/env python3
"""Compile and run the iPad transcript's pure logic checks on macOS."""

import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCES = [
    ROOT / "app/ios/Sources/Conversation/Transcript/ReadReceiptPolicy.swift",
    ROOT / "app/ios/Sources/Conversation/Transcript/TranscriptViewportPositioning.swift",
    ROOT / "app/ios/Sources/Conversation/Transcript/TranscriptTextPresentation.swift",
    ROOT / "app/ios/Sources/Conversation/Transcript/TranscriptTextUpdate.swift",
    ROOT / "app/ios/Sources/Conversation/Transcript/TranscriptLinks.swift",
]

MAIN = r'''
import AppKit
import Darwin
import Foundation

var failures = 0
func expect(_ condition: Bool, _ message: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(message)\n".utf8))
    }
}

// A displayed tail at T1 must not be sent while the list still shows T0 or
// carries a different kind of read state; otherwise the host rightly rejects
// it as a displayed-activity conflict.
let stale = ReadReceiptPolicy.localSendDecision(listedConversationID: "conversation", listedUnread: true,
    listedHasNativeReadState: false, listedActivityUnixMs: 1_000, displayedActivityUnixMs: 2_000, displayedMatches: true)
expect(stale == .waitForAlignedList, "列表活动仍是旧版本时不应发送已读回执")
let mismatchedState = ReadReceiptPolicy.localSendDecision(listedConversationID: "conversation", listedUnread: true,
    listedHasNativeReadState: true, listedActivityUnixMs: 2_000, displayedActivityUnixMs: 2_000, displayedMatches: true)
expect(mismatchedState == .waitForAlignedList, "列表与正文已读状态种类不一致时不应发送")
let aligned = ReadReceiptPolicy.localSendDecision(listedConversationID: "conversation", listedUnread: true,
    listedHasNativeReadState: false, listedActivityUnixMs: 2_000, displayedActivityUnixMs: 2_000, displayedMatches: true)
expect(aligned == .send, "列表活动与正文末尾一致时应允许发送已读回执")

// A rejection is not a permanent latch, but the unchanged inputs alone must
// not retry in a loop: exactly one new list revision or refocus unlocks it.
let identity = ReadReceiptIdentity(runtimeID: "runtime", conversationID: "conversation",
    nativeConversationID: nil, nativeRevision: nil, displayedActivityUnixMs: 2_000)
let conflict = ConflictedReadReceipt(identity: identity, listRevision: 7, focusGeneration: 3)
expect(!ReadReceiptPolicy.mayAttempt(identity: identity, conflict: conflict, listRevision: 7, focusGeneration: 3),
       "同一列表版本和焦点代次不应循环重试被拒回执")
expect(ReadReceiptPolicy.mayAttempt(identity: identity, conflict: conflict, listRevision: 8, focusGeneration: 3),
       "列表刷新后应允许重试被拒回执")
expect(ReadReceiptPolicy.mayAttempt(identity: identity, conflict: conflict, listRevision: 7, focusGeneration: 4),
       "重新聚焦或打开后应允许重试被拒回执")
expect(ReadReceiptPolicy.mayAttempt(identity: ReadReceiptIdentity(runtimeID: "runtime", conversationID: "conversation",
    nativeConversationID: nil, nativeRevision: nil, displayedActivityUnixMs: 3_000), conflict: conflict,
    listRevision: 7, focusGeneration: 3), "正文前进后的新证据不应被旧冲突阻挡")

// Width changes reflow rows. Restoring by row identity and distance keeps the
// same row at the same visual position instead of trusting a transient clamp.
let insetTop: CGFloat = 20
let oldItemY: CGFloat = 640
let oldOffset: CGFloat = 300
let distance = transcriptViewportDistance(itemY: oldItemY, contentOffsetY: oldOffset, topInset: insetTop)
let reflowedItemY: CGFloat = 940
let restored = transcriptAnchoredContentOffset(itemY: reflowedItemY, distance: distance,
    fallbackOffset: 0, minimumOffset: -insetTop, maximumOffset: 2_000)
expect(abs((reflowedItemY - (restored + insetTop)) - distance) < 0.001,
       "宽高变化后应按同一行和原可视距离恢复阅读位置")
let clamped = transcriptAnchoredContentOffset(itemY: nil, distance: distance,
    fallbackOffset: 9_000, minimumOffset: -insetTop, maximumOffset: 2_000)
expect(clamped == 2_000, "恢复阅读位置时仍应受可滚动范围约束")

// Tool-shaped content is data, not assistant prose. Compaction details join
// reasoning and tool output on the same plain-text dispatch.
expect(transcriptTextPresentation(for: .assistantProse) == .markdown,
       "助手普通回复仍应按 Markdown 渲染")
expect(transcriptTextPresentation(for: .contextCompactionDetail) == .plain(codeFont: false),
       "上下文压缩详情应按纯文本渲染")
expect(transcriptTextPresentation(for: .reasoning) == .plain(codeFont: false),
       "模型推理应按纯文本渲染")
expect(transcriptTextPresentation(for: .toolOutput) == .plain(codeFont: true),
       "工具输出应按等宽纯文本渲染")

// Streaming appends must be distinguishable from replacement. The UIKit text
// view uses this to append a suffix without resetting TextKit's selection.
let font = NSAttributedString(string: "开始", attributes: [.font: NSFont.systemFont(ofSize: 16)])
let streaming = NSMutableAttributedString(attributedString: font)
streaming.append(NSAttributedString(string: "\n追加", attributes: [.font: NSFont.systemFont(ofSize: 16)]))
expect(transcriptTextUpdatePlan(old: font, new: streaming) == .append(location: font.length, length: 3),
       "流式内容只追加时应识别为追加更新")
expect(transcriptSelectionAfterUpdate(NSRange(location: 1, length: 1),
       plan: .append(location: font.length, length: 3)) == NSRange(location: 1, length: 1),
       "追加更新应保留已选范围")
let replaced = NSAttributedString(string: "改写了\n追加", attributes: [.font: NSFont.systemFont(ofSize: 16)])
expect(transcriptTextUpdatePlan(old: font, new: replaced) == .replace,
       "已有内容变化时不应误按追加处理")
expect(transcriptSelectionAfterUpdate(NSRange(location: 1, length: 1), plan: .replace) == nil,
       "替换更新不能声称保留了旧选区")

expect(transcriptOpenFileHref(URL(string: "/tmp/a%20b.swift:12")!) == "/tmp/a%20b.swift:12",
       "空格编码和行号要完整送到宿主，由宿主匹配消息后解码")
expect(transcriptOpenFileHref(URL(string: "src/a%23b.swift#L42", relativeTo: URL(string: "file:///tmp/"))!) == "src/a%23b.swift#L42",
       "相对链接应保留文件名中的井号编码、行号和原始相对位置")
expect(transcriptOpenFileHref(URL(string: "https://example.com/a%20b")!) == "https://example.com/a%20b",
       "外部 URL 不应按文件路径解码")

if failures != 0 { exit(1) }
print("PASS iOS transcript pure logic")
'''

def main() -> int:
    scratch_parent = Path(tempfile.gettempdir()) / "velune-checks" / ROOT.name
    scratch_parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch_parent) as scratch:
        scratch_path = Path(scratch)
        main_source = scratch_path / "main.swift"
        binary = scratch_path / "check-ios-transcript-logic"
        main_source.write_text(MAIN, encoding="utf-8")
        compile_command = ["xcrun", "swiftc", "-O", "-o", str(binary), *map(str, SOURCES), str(main_source)]
        compiled = subprocess.run(compile_command, cwd=ROOT, text=True, capture_output=True)
        if compiled.returncode:
            sys.stderr.write(compiled.stderr)
            return compiled.returncode
        checked = subprocess.run([str(binary)], cwd=ROOT, text=True)
        return checked.returncode


if __name__ == "__main__":
    sys.exit(main())
