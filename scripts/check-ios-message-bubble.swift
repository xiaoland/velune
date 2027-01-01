import QuartzCore
import SwiftUI
import UIKit

// Stubs stand in for UniFFI/generated and attachment types. The view under
// test is the real production implementation; these types only satisfy its
// inputs so hit-testing and menu delegation can run in a UIKit process.
enum L10n {
    static func text(_ key: String) -> String { key }
    static func diagnostic(_ key: String) -> String { key }
}

enum DeliveredBlock {
    case text(String), notice(String), runtimeFailure(String, String, Int), file(String), image(String), contextCompaction(String)
}
struct DeliveredMessage { var id = "message" }
final class ConversationModel {}
final class TranscriptAttachmentButton: UIButton {
    func configure(model: ConversationModel, message: DeliveredMessage, index: Int) {}
}

var failures = 0
func expect(_ condition: Bool, _ message: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(message)\n".utf8))
    }
}

func descendants(of view: UIView) -> [UIView] {
    view.subviews.flatMap { [$0] + descendants(of: $0) }
}

func isDescendant(_ view: UIView?, of ancestor: UIView) -> Bool {
    var current = view
    while let view = current {
        if view === ancestor { return true }
        current = view.superview
    }
    return false
}

@main
struct CheckMessageBubble {
    static func main() {
        let selection = TranscriptUserMessageTextSelection()
        var producedMenuTitles: [String] = []
        let bubble = TranscriptUserMessageBubbleView()
        bubble.configure(blocks: [.text("短"), .file("a.txt")], message: DeliveredMessage(),
                         model: ConversationModel(), attachmentOffset: 0) {
            var items = [UIAction(title: "复制消息") { _ in }]
            if selection.hasText { items.append(selection.action()) }
            producedMenuTitles = items.map(\.title)
            return items
        }
        selection.view = bubble
        bubble.frame = CGRect(x: 100, y: 100, width: 260, height: 120)
        bubble.layoutIfNeeded()
        CATransaction.flush()

        let views = descendants(of: bubble)
        guard let text = views.compactMap({ $0 as? TranscriptSelectableTextView }).first,
              let attachment = views.compactMap({ $0 as? TranscriptAttachmentButton }).first,
              let menuZone = bubble.subviews.first(where: { view in
                  view.interactions.contains { $0 is UIContextMenuInteraction }
              }),
              let interaction = menuZone.interactions.compactMap({ $0 as? UIContextMenuInteraction }).first else {
            FileHandle.standardError.write(Data("FAIL 气泡应同时包含文本、附件和菜单区域\n".utf8))
            exit(1)
        }

        let padding = CGPoint(x: 2, y: 2)
        expect(bubble.hitTest(padding, with: nil) === menuZone, "气泡内边距应命中菜单区域")
        expect(bubble.hitTest(CGPoint(x: -1, y: -1), with: nil) == nil, "气泡外空白不应命中气泡菜单区域")
        let insideText = text.convert(CGPoint(x: min(2, max(1, text.bounds.width / 2)), y: max(1, text.bounds.height / 2)), to: bubble)
        expect(!text.isUserInteractionEnabled && !text.isSelectable, "平时用户气泡文字不应抢占触摸或选择")
        expect(bubble.hitTest(insideText, with: nil) === menuZone, "文字上的触摸应落到气泡菜单区域")

        let menuTextLocation = text.convert(CGPoint(x: 1, y: 1), to: menuZone)
        expect(bubble.contextMenuInteraction(interaction, configurationForMenuAtLocation: menuTextLocation) != nil,
               "文字上的长按应能打开气泡菜单")
        expect(producedMenuTitles.contains("选择文字"), "有文字时消息菜单应包含选择文字")
        expect(isDescendant(bubble.hitTest(attachment.convert(CGPoint(x: 2, y: 2), to: bubble), with: nil), of: attachment),
               "附件按钮应保留自己的触摸和菜单")
        expect(attachment.frame.width > 0 && attachment.frame.height > 0, "含附件的用户消息应布置附件控件")
        guard bubble.contextMenuInteraction(interaction, configurationForMenuAtLocation: padding) != nil else {
            FileHandle.standardError.write(Data("FAIL 气泡内边距长按应能打开消息菜单\n".utf8))
            exit(1)
        }
        // A command-line Mac Catalyst process cannot host a UITextView in a
        // real window, which UITargetedPreview requires. The interaction itself
        // is tested above; lock the preview ownership at the source boundary.
        let source = (try? String(contentsOfFile: "app/ios/Sources/Conversation/Transcript/MessageBubble.swift", encoding: .utf8)) ?? ""
        expect(source.contains("UITargetedPreview(view: self"), "气泡菜单预览应使用气泡自身")
        expect(!source.contains("previewSource("), "不得恢复沿 superview 猜测 SwiftUI 容器")
        let messageSource = (try? String(contentsOfFile: "app/ios/Sources/Conversation/Transcript/MessageView.swift", encoding: .utf8)) ?? ""
        expect(messageSource.contains("textSelection.hasText"), "气泡菜单和行内更多菜单应共用选择文字动作")
        expect(messageSource.contains("menu: messageActions(edit: edit, fork: fork, deletion: deletion, textSelection: textSelection)"),
               "VoiceOver 可触达的行内更多按钮应使用同一组消息动作")

        selection.selectText()
        expect(text.isUserInteractionEnabled && text.isSelectable, "选择文字后应在原气泡内启用系统文本选择")
        expect(text.selectedRange.location == 0 && text.selectedRange.length == text.textStorage.length,
               "选择文字后应默认全选第一段文字")
        expect(isDescendant(bubble.hitTest(insideText, with: nil), of: text), "选择模式下文字触摸应由 UITextView 接收")
        expect(bubble.contextMenuInteraction(interaction, configurationForMenuAtLocation: menuTextLocation) == nil,
               "选择模式下文字上的长按不应再弹出气泡菜单")

        text.selectedRange = NSRange(location: 0, length: 0)
        expect(!text.isSelectable && !text.isUserInteractionEnabled && text.selectedRange.length == 0,
               "选区清空后应退出选择模式且不留残余选区")

        selection.selectText()
        expect(text.selectedRange.length == text.textStorage.length, "再次选择文字应能重新进入全选状态")
        bubble.configure(blocks: [.text("短"), .file("a.txt")], message: DeliveredMessage(id: "reused"),
                         model: ConversationModel(), attachmentOffset: 0) { [selection.action()] }
        expect(!text.isSelectable && !text.isUserInteractionEnabled && text.selectedRange.length == 0,
               "气泡视图复用后应退出选择模式")

        let empty = TranscriptUserMessageBubbleView()
        empty.configure(blocks: [.text("\n")], message: DeliveredMessage(id: "empty"),
                        model: ConversationModel(), attachmentOffset: 0) { [] }
        let emptySelection = TranscriptUserMessageTextSelection()
        emptySelection.view = empty
        expect(!emptySelection.hasText, "没有可见文字时不应提供选择文字动作")

        let multi = TranscriptUserMessageBubbleView()
        multi.configure(blocks: [.text("第一"), .text("第二")], message: DeliveredMessage(id: "multi"),
                        model: ConversationModel(), attachmentOffset: 0) { [] }
        let multiSelection = TranscriptUserMessageTextSelection()
        multiSelection.view = multi
        multiSelection.selectText()
        let texts = descendants(of: multi).compactMap { $0 as? TranscriptSelectableTextView }
        expect(texts.count == 2 && texts.first?.selectedRange.length == texts.first?.textStorage.length && texts.last?.isSelectable == false,
               "多段文字时应选择第一段而不把选择扩到其他段")

        let short = TranscriptUserMessageBubbleView()
        short.configure(blocks: [.text("短")], message: DeliveredMessage(), model: ConversationModel(), attachmentOffset: 0) { [] }
        let shortSize = short.sizeThatFits(CGSize(width: 620, height: CGFloat.greatestFiniteMagnitude))
        expect(shortSize.width < 160, "短消息气泡宽度应贴合文字而不是撑满整行")
        let longText = String(repeating: "long text ", count: 80)
        let long = TranscriptUserMessageBubbleView()
        long.configure(blocks: [.text(longText)], message: DeliveredMessage(), model: ConversationModel(), attachmentOffset: 0) { [] }
        let longSize = long.sizeThatFits(CGSize(width: 620, height: CGFloat.greatestFiniteMagnitude))
        expect(longSize.width == 620 && longSize.height > shortSize.height * 2,
               "长消息气泡应使用可用宽度并增加高度")

        if failures != 0 { exit(1) }
        print("PASS iOS message bubble")
    }
}
