import SwiftUI

struct HistoryDeletionFailure: Equatable {
    let deletion: HistoryDeletion
    let scope: HistoryDeletion.Scope
    let detail: String
}

struct HistoryDeletion: Equatable {
    enum Scope { case messageOnly, messageAndFollowing }

    let messageID: String
    let revision: String
    let only: Bool
    let following: Bool
    let followingTurns: UInt32?

    var detail: String {
        var lines = [L10n.text("删除消息不会生成新回复。")]
        if only { lines.append(L10n.text("仅删除此条会保留后续回复和工具记录。")) }
        if following {
            if let followingTurns, followingTurns > 0 {
                lines.append(L10n.text("截断将移除这条消息、本轮后续内容和之后的 {value} 轮。", followingTurns))
            } else {
                lines.append(L10n.text("截断将移除这条消息及其后的全部内容。"))
            }
        }
        return lines.joined(separator: "\n")
    }
}

/// A user message opened for editing against the history revision the core offered.
struct HistoryEdit: Identifiable {
    let message: DeliveredMessage
    /// The replacement can go into this conversation; otherwise only a fork can continue.
    let inPlace: Bool
    var revision: String
    /// Turns after this message that a replacement in place discards.
    var followingTurns: UInt32? = nil
    /// Why the edit may continue only in a new conversation.
    var inPlaceUnavailable: String? = nil
    /// The history moved after the editor opened; the next submit confirms the new range.
    var historyChanged = false
    var deliveryUnconfirmed = false
    var deliverySubmissionID: String?
    var id: String { message.id }

    /// Only the text the user typed; notices and attachments are not editable text.
    var text: String {
        message.blocks.compactMap { if case .text(let text) = $0, !text.isEmpty { return text }; return nil }.joined(separator: "\n\n")
    }
    var attachmentNames: [String] {
        message.blocks.enumerated().compactMap { $0.element.isAttachment ? $0.element.attachmentName($0.offset) : nil }
    }

    func inPlaceDetail(running: Bool) -> String {
        if let count = followingTurns, count > 0 {
            return running ? L10n.text("先停止当前轮次，再替换此消息及之后的 {value} 轮", count)
                           : L10n.text("替换此消息及之后的 {value} 轮", count)
        }
        return running ? L10n.text("先停止当前轮次，再替换此消息") : L10n.text("替换此消息")
    }
}

extension DeliveredBlock {
    var isAttachment: Bool {
        switch self {
        case .image, .file: true
        default: false
        }
    }

    func attachmentName(_ index: Int) -> String {
        switch self {
        case .file(let path, _):
            let name = URL(fileURLWithPath: path).lastPathComponent
            return name.isEmpty ? L10n.text("原附件") : name
        case .image(let mediaType, let source):
            if case .path(let path) = source, !URL(fileURLWithPath: path).lastPathComponent.isEmpty {
                return URL(fileURLWithPath: path).lastPathComponent
            }
            return L10n.text("原消息图片 {0}.{1}", index + 1, imageExtension(mediaType))
        default:
            return L10n.text("原附件")
        }
    }
}

func imageExtension(_ mediaType: String?) -> String {
    switch mediaType?.lowercased() {
    case "image/jpeg": "jpg"
    case "image/gif": "gif"
    case "image/webp": "webp"
    case "image/heic", "image/heif": "heic"
    default: "png"
    }
}

/// The history editor: the text, the original attachments it keeps, and
/// where the conversation continues. The user chooses the placement.
struct HistoryEditSheet: View {
    @ObservedObject var model: ConversationModel
    let edit: HistoryEdit
    let opened: (ConversationTarget) -> Void
    @State private var text: String
    @State private var placement: EditPlacement
    @State private var confirmingResend = false
    @FocusState private var focused: Bool

    init(model: ConversationModel, edit: HistoryEdit, opened: @escaping (ConversationTarget) -> Void) {
        self.model = model; self.edit = edit; self.opened = opened
        _text = State(initialValue: edit.text)
        _placement = State(initialValue: edit.inPlace ? .inPlace : .fork)
    }

    private var canSubmit: Bool {
        !model.submittingEdit && (!text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !edit.attachmentNames.isEmpty)
    }

    var body: some View {
        NavigationStack {
            Form {
                if edit.historyChanged {
                    Section {
                        Label(L10n.text("编辑期间会话历史已更新。再次提交将按最新历史替换此消息及之后的内容。"), systemImage: "clock.arrow.circlepath")
                            .font(.callout)
                    }
                }
                Section {
                    TextEditor(text: $text)
                        .focused($focused)
                        .frame(minHeight: 140, maxHeight: 320)
                        .disabled(model.submittingEdit)
                        .accessibilityIdentifier("historyEditText")
                    if !edit.attachmentNames.isEmpty {
                        Label(L10n.text("保留原附件：{value}", edit.attachmentNames.joined(separator: L10n.text("、"))), systemImage: "paperclip")
                            .font(.footnote).foregroundStyle(.secondary).lineLimit(2)
                    }
                }
                Section {
                    Picker(L10n.text("继续方式"), selection: $placement) {
                        if edit.inPlace {
                            PlacementLabel(title: L10n.text("在原会话中继续"), detail: edit.inPlaceDetail(running: model.isRunning)).tag(EditPlacement.inPlace)
                        }
                        PlacementLabel(title: L10n.text("在新会话中继续"), detail: L10n.text("保留原会话，从此处创建分支并发送"))
                            .tag(EditPlacement.fork)
                    }
                    .pickerStyle(.inline).labelsHidden()
                } header: {
                    Text(L10n.text("继续方式"))
                } footer: {
                    if !edit.inPlace, let reason = edit.inPlaceUnavailable { Text(reason) }
                }
                if let failure = model.failure {
                    Section { Text(failure).font(.callout).foregroundStyle(.red) }
                }
            }
            .navigationTitle(L10n.text("编辑消息"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.text("取消")) { model.editing = nil }.disabled(model.submittingEdit)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if model.submittingEdit { ProgressView() } else {
                        Button(placement == .inPlace ? L10n.text("替换并发送") : L10n.text("分叉并发送"), action: submit)
                            .disabled(!canSubmit)
                            .keyboardShortcut(.return, modifiers: .command)
                    }
                }
            }
        }
        .interactiveDismissDisabled(model.submittingEdit)
        .onAppear { focused = true }
        .confirmationDialog(L10n.text("发送结果未知"), isPresented: $confirmingResend, titleVisibility: .visible) {
            Button(L10n.text("再次发送")) { sendEdit() }
        } message: {
            Text(L10n.text("请核对会话。原消息可能已发送，再次发送可能产生重复消息。"))
        }
    }

    private func submit() {
        guard canSubmit else { return }
        if model.editing?.deliveryUnconfirmed == true {
            confirmingResend = true
            return
        }
        sendEdit()
    }

    private func sendEdit() {
        model.submitEdit(text.trimmingCharacters(in: .whitespacesAndNewlines), placement: placement, opened: opened)
    }
}

private struct PlacementLabel: View {
    let title: String
    let detail: String
    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
            Text(detail).font(.footnote).foregroundStyle(.secondary)
        }
    }
}
