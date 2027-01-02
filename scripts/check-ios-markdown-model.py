#!/usr/bin/env python3
"""Run the iPad Markdown block-model checks against the real swift-markdown parser."""

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRATCH = Path(tempfile.gettempdir()) / "velune-checks" / ROOT.name / "ios-markdown-model-check"

PACKAGE = '''// swift-tools-version: 5.9
import PackageDescription
let package = Package(name: "ios-markdown-model-check", platforms: [.macOS(.v13)], dependencies: [
    .package(url: "https://github.com/swiftlang/swift-markdown.git", exact: "0.9.0")
], targets: [.executableTarget(name: "check", dependencies: [.product(name: "Markdown", package: "swift-markdown")])])
'''

MAIN = r'''
import Foundation

struct PreparedFixture: Decodable {
    let source: String
    let marker: String
}
let preparations = try JSONDecoder().decode([String: PreparedFixture].self,
    from: Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2])))
func prepareTranscriptMarkdown(source: String) -> PreparedFixture? { preparations[source] }

var failures = 0
func expect(_ condition: Bool, _ message: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(message)\n".utf8))
    }
}

let source = """
# 标题

第一 **粗体** [链接](https://example.com) 和 `代码`。

- 一
- 二

> 引用
> 继续

```swift
let a = 1
```

| A | B |
| :- | -: |
| [会话](cohub://spaces/w/sessions/s) | 2 |
"""
let model = TranscriptMarkdownModel.parse(source)
expect(model.segments.count == 3, "连续正文、代码块、表格应分成三个块")
guard model.segments.count == 3, case .prose(let paragraphs) = model.segments[0] else {
    FileHandle.standardError.write(Data("FAIL 连续正文没有保持为一个 prose 块\n".utf8))
    exit(1)
}
expect(paragraphs.count == 5, "标题、段落、两个列表项和引用段落解析成的段落数不符合预期")
expect(paragraphs[0].headingLevel == 1, "标题层级丢失")
expect(paragraphs[1].inlines.contains { $0.bold && $0.text == "粗体" }, "粗体样式丢失")
expect(paragraphs[1].inlines.contains { $0.link == "https://example.com" && $0.text == "链接" }, "正文链接内容或目标丢失")
expect(paragraphs[1].inlines.contains { $0.code && $0.text == "代码" }, "行内代码样式丢失")
expect(paragraphs[2].placement.marker == "•" && paragraphs[3].placement.marker == "•", "无序列表标记丢失")
expect(paragraphs[2].placement.listDepth == 1, "列表缩进层级丢失")
expect(paragraphs[4].placement.quoteGuides == [0] && paragraphs[4].inlines.contains { $0.text.contains("引用 继续") }, "引用深度或软换行丢失")

guard case .code(let language, let code, _) = model.segments[1] else {
    FileHandle.standardError.write(Data("FAIL 代码块没有独立分段\n".utf8))
    exit(1)
}
expect(language == "swift", "代码块语言丢失")
expect(code == "let a = 1", "代码块原始内容丢失")

guard case .table(let table, _) = model.segments[2] else {
    FileHandle.standardError.write(Data("FAIL 表格没有独立分段\n".utf8))
    exit(1)
}
expect(table.rows.count == 2 && table.rows[0].header, "表格行或表头丢失")
expect(table.alignments == [.left, .right], "表格对齐丢失")
expect(table.rows[1].cells[0].contains { $0.link == "cohub://spaces/w/sessions/s" && $0.text == "会话" },
       "表格单元格里的会话链接丢失")
expect(table.markdown.contains("cohub://spaces/w/sessions/s"), "复制表格用的 Markdown 丢失链接")


let cjk = TranscriptMarkdownModel.parse("中文。**粗体**继续")
guard case .prose(let cjkParagraphs) = cjk.segments.first else {
    FileHandle.standardError.write(Data("FAIL 中文强调正文没有解析为 prose\n".utf8))
    exit(1)
}
expect(cjkParagraphs[0].inlines.contains { $0.bold && $0.text == "粗体" }, "中文标点旁的粗体不应丢失")
expect(!cjkParagraphs[0].inlines.contains { $0.text.contains("\u{200B}") }, "中文强调解析辅助字符不得进入文本")


let bare = TranscriptMarkdownModel.parse("打开 https://example.com/a?b=1 或 mail me@example.com")
guard case .prose(let bareParagraphs) = bare.segments.first else {
    FileHandle.standardError.write(Data("FAIL 裸链接正文没有解析为 prose\n".utf8))
    exit(1)
}
expect(bareParagraphs[0].inlines.contains { $0.link == "https://example.com/a?b=1" }, "裸 HTTPS 链接应保留 GFM autolink 行为")
expect(bareParagraphs[0].inlines.contains { $0.link == "mailto:me@example.com" }, "裸邮箱应保留 GFM autolink 行为")

let linkedPath = TranscriptMarkdownModel.parse("打开 /tmp/report.txt:12 查看")
guard case .prose(let pathParagraphs) = linkedPath.segments.first else {
    FileHandle.standardError.write(Data("FAIL 文件路径正文没有解析为 prose\n".utf8))
    exit(1)
}
expect(pathParagraphs[0].inlines.contains { $0.link == "/tmp/report.txt:12" },
       "普通文件路径应保留为可路由链接")

let nested = TranscriptMarkdownModel.parse("""
> 3. # Title
>
>    ```swift
>    let exact = "：**"
>    ```
>
>    | A |
>    | - |
>    | B |
>
>    ---
>
>    tail
""")
let nesting = nested.segments.flatMap { segment -> [String] in
    func describe(_ kind: String, _ placement: TranscriptMarkdownPlacement) -> String {
        "\(kind):\(placement.indent):\(placement.quoteGuides):\(placement.marker ?? "")"
    }
    switch segment {
    case .prose(let paragraphs): return paragraphs.map { describe("prose", $0.placement) }
    case .code(_, _, let placement): return [describe("code", placement)]
    case .table(_, let placement): return [describe("table", placement)]
    case .thematicBreak(let placement): return [describe("rule", placement)]
    }
}
expect(nesting == ["prose:42:[0]:3.", "code:42:[0]:", "table:42:[0]:", "rule:42:[0]:", "prose:42:[0]:"],
       "列表、引用及块首标记: \(nesting)")
let quoteInList = TranscriptMarkdownModel.parse("- > > ---")
expect(quoteInList.segments == [.thematicBreak(placement: .init(
    listDepth: 1, quoteGuides: [24, 42], marker: "•", markerIndent: 0
))], "列表内的引用线必须位于列表标记之后")

let tableWithEmphasis = TranscriptMarkdownModel.parse("> | 标题 |\n> | - |\n> | 中文**(例)**中文 |")
if case .table(let table, _) = tableWithEmphasis.segments.first {
    expect(table.rows[1].cells[0].contains { $0.bold && $0.text == "(例)" }, "表格内的中文强调丢失")
    expect(table.markdown.contains("中文**(例)**中文"), "复制表格用的 Markdown 不应带解析标记")
} else {
    expect(false, "引用中的表格没有解析成表格")
}

let imageSource = "https://example.invalid/image.png"
let imageTarget = "https://example.invalid/details"
let image = TranscriptMarkdownModel.parse("看 [![示意图](\(imageSource))](\(imageTarget)) 与 ![独立图片](\(imageSource))<br class=\"wide\">换行")
if case .prose(let paragraphs) = image.segments.first {
    let inlines = paragraphs[0].inlines
    expect(inlines.contains { $0.text == "示意图" && $0.link == imageTarget }, "图片替代文字应走外层链接")
    expect(inlines.contains { $0.text == "独立图片" && $0.link == imageSource }, "无外层链接时替代文字应指向图片地址")
    expect(inlines.map(\.text).joined() == "看 示意图 与 独立图片\n换行", "带属性的 HTML br 仍应显示为硬换行")
} else {
    expect(false, "正文图片没有保留在连续段落中")
}

struct Sample: Decodable {
    let id, source, text: String
    let strong, emphasis, strike, code, links: [String]?
}
let data = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
for sample in try JSONDecoder().decode([Sample].self, from: data) {
    var inlines: [TranscriptMarkdownInline] = []
    let text = TranscriptMarkdownModel.parse(sample.source).segments.map { segment -> String in
        switch segment {
        case .prose(let paragraphs):
            inlines += paragraphs.flatMap(\.inlines)
            return paragraphs.map { $0.inlines.map(\.text).joined() }.joined(separator: "\n")
        case .code(_, let source, _): return source
        default: return ""
        }
    }.joined(separator: "\n")
    func runs(_ matches: (TranscriptMarkdownInline) -> Bool) -> [String] {
        var active = false
        var result: [String] = []
        for inline in inlines {
            if matches(inline) {
                if active { result[result.count - 1] += inline.text } else { result.append(inline.text) }
                active = true
            } else { active = false }
        }
        return result
    }
    expect(text == sample.text, "\(sample.id) copy/find text: \(text.debugDescription)")
    expect(runs(\.bold) == (sample.strong ?? []), "\(sample.id) strong")
    expect(runs(\.italic) == (sample.emphasis ?? []), "\(sample.id) emphasis")
    expect(runs(\.strikethrough) == (sample.strike ?? []), "\(sample.id) strike")
    expect(runs(\.code) == (sample.code ?? []), "\(sample.id) inline code")
    expect(inlines.compactMap(\.link) == (sample.links ?? []), "\(sample.id) link destinations")
}

if failures != 0 { exit(1) }
print("PASS iOS markdown model")
'''


def main() -> int:
    sources = SCRATCH / "Sources" / "check"
    sources.mkdir(parents=True, exist_ok=True)
    (SCRATCH / "Package.swift").write_text(PACKAGE, encoding="utf-8")
    (sources / "main.swift").write_text(MAIN, encoding="utf-8")
    for name in ["TranscriptMarkdownModel.swift", "TranscriptMarkdownParser.swift"]:
        shutil.copyfile(ROOT / "app/ios/Sources/Conversation/Transcript" / name, sources / name)
    shutil.copyfile(ROOT / "app/mac/TranscriptRendering/TranscriptMarkdownDocument.swift",
                    sources / "TranscriptMarkdownDocument.swift")
    fixtures = ROOT / "packages/test-support/fixtures/transcript-markdown.json"
    prepared = SCRATCH / "prepared.json"
    with prepared.open("w", encoding="utf-8") as out:
        subprocess.run(["cargo", "run", "--quiet", "--locked", "-p", "velune-markdown",
                        "--example", "prepare_fixtures", "--", str(fixtures), "> | 标题 |\n> | - |\n> | 中文**(例)**中文 |"],
                       cwd=ROOT, stdout=out, check=True)
    checked = subprocess.run(["swift", "run", "-q", "--jobs", "2", "check", str(fixtures), str(prepared)],
                             cwd=SCRATCH, text=True)
    return checked.returncode


if __name__ == "__main__":
    sys.exit(main())
