import SwiftUI

/// Owned by one peer's ConversationModel. A sheet holds this exact instance,
/// never an index into the focused pane or the latest list of requests.
@MainActor
final class ConversationRequest: ObservableObject, Identifiable {
    let conversation: String
    let runtime: String
    let interaction: RuntimeInteraction
    @Published private(set) var replyAccess: InteractionReplyAccess?
    var parentOnly: Bool { replyAccess?.answerInParent == true }
    var canReply: Bool { replyAccess?.allowed == true }
    var replyReason: String? { replyAccess?.reason }
    var sendsMessage: Bool {
        if case .asyncUserInput(_, .conversationInput) = interaction.kind { return true }
        return false
    }
    let questions: [InteractionQuestion]
    let title: String
    let detail: String
    let asynchronous: Bool
    @Published private(set) var flight: InteractionReplyFlight?
    @Published var failure: String?
    @Published private var text: [String: String] = [:]
    @Published private var choices: [String: Set<String>] = [:]

    init(_ interaction: RuntimeInteraction, in snapshot: DeliveredSnapshot) {
        self.interaction = interaction
        conversation = snapshot.conversation.id
        runtime = snapshot.contextRuntimeId
        replyAccess = snapshot.followUp.interactionReplies.first { $0.interactionId == interaction.id }
        let sender = interaction.source.flatMap { $0.subAgent ? "\n" + $0.conversationId : nil } ?? ""
        switch interaction.kind {
        case .approval(let heading, let message, _, _):
            title = L10n.diagnostic(heading) + sender
            let fallback = ["请决定是否允许工具操作", "请决定是否允许此工具操作", "此请求需要在 Claude Code 中处理，你可以在这里取消。"].contains(message)
            detail = fallback ? L10n.text(message) : message
            questions = []
            asynchronous = false
        case .userInput(let items):
            title = L10n.text("需要你的回答") + sender
            detail = items.first?.text ?? ""
            questions = items
            asynchronous = false
        case .asyncUserInput(let items, _):
            title = L10n.text("代理提问") + sender
            detail = items.first?.text ?? ""
            questions = items
            asynchronous = true
        }
        for question in questions {
            guard let value = question.defaultText else { continue }
            if question.options.contains(where: { $0.id == value }) { choices[question.id] = [value] }
            else if question.options.isEmpty || question.allowOther { text[question.id] = value }
        }
    }

    func updateAccess(in snapshot: DeliveredSnapshot) {
        replyAccess = snapshot.followUp.interactionReplies.first { $0.interactionId == interaction.id }
    }

    var submitted: Bool { flight != nil }
    var hiddenWhileSubmitting: Bool { flight?.hidesCard(asynchronous: asynchronous, failure: failure) == true }
    var progressTitle: String? { flight?.progressTitle(asynchronous: asynchronous) }

    func beginReply(_ reply: RuntimeInteractionReply) {
        failure = nil
        flight = InteractionReplyFlight(reply)
    }

    func failReply(_ detail: String) {
        flight = nil
        failure = detail
    }

    func finishReply() {
        flight = nil
    }

    func matches(_ other: RuntimeInteraction, in snapshot: DeliveredSnapshot) -> Bool {
        conversation == snapshot.conversation.id && runtime == snapshot.contextRuntimeId && interaction == other
    }

    var inline: Bool {
        guard !parentOnly, !asynchronous, title.count <= 60, detail.count <= 90, !detail.contains("\n") else { return false }
        if case .approval(_, _, let options, let mode) = interaction.kind {
            return mode == .standard && options.count <= 3 && options.allSatisfy { $0.displayLabel.count <= 20 }
        }
        return questions.count == 1 && questions[0].options.isEmpty && !questions[0].multiline
    }

    func selected(_ option: InteractionOption, for question: InteractionQuestion) -> Bool {
        choices[question.id]?.contains(option.id) == true
    }

    func select(_ option: InteractionOption, for question: InteractionQuestion) {
        if question.multiple {
            choices[question.id, default: []].formSymmetricDifference([option.id])
        } else {
            choices[question.id] = [option.id]
            text[question.id] = nil
        }
    }

    func answer(_ question: InteractionQuestion) -> Binding<String> {
        Binding(get: { self.text[question.id] ?? "" }, set: { value in
            self.text[question.id] = value
            if !question.multiple { self.choices[question.id] = nil }
        })
    }

    var answers: [InteractionAnswer] {
        questions.map { question in
            var values = question.options.filter { selected($0, for: question) }.map(\.id)
            if let value = text[question.id], !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                values.append(value)
            }
            return InteractionAnswer(questionId: question.id, values: values)
        }
    }
}

/// The same answer controls serve the compact card and the full, scrollable form.
struct InteractionView: View {
    @ObservedObject var request: ConversationRequest
    let busy: Bool
    let reply: (RuntimeInteractionReply) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if case .approval(_, _, let options, _) = request.interaction.kind {
                if !request.detail.isEmpty {
                    Text(request.detail).font(.callout).textSelection(.enabled)
                }
                reasonLine
                ViewThatFits(in: .horizontal) {
                    HStack { decisions(options) }.fixedSize(horizontal: true, vertical: false)
                    VStack(alignment: .leading) { decisions(options) }
                }
            } else {
                ForEach(Array(request.questions.enumerated()), id: \.element.id) { index, question in
                    VStack(alignment: .leading, spacing: 8) {
                        if request.questions.count > 1 {
                            Text("\(index + 1) / \(request.questions.count)").font(.caption).foregroundStyle(.secondary)
                        }
                        Text(question.text).font(.callout).textSelection(.enabled)
                        ForEach(question.options, id: \.id) { option in
                            let selected = request.selected(option, for: question)
                            let symbol = question.multiple ? (selected ? "checkmark.square.fill" : "square")
                                : (selected ? "checkmark.circle.fill" : "circle")
                            Button { request.select(option, for: question) } label: {
                                Label(option.displayLabel, systemImage: symbol)
                                    .multilineTextAlignment(.leading).frame(minHeight: 32)
                            }
                            .accessibilityAddTraits(selected ? .isSelected : [])
                        }
                        if question.options.isEmpty || question.allowOther {
                            let label = question.options.isEmpty ? L10n.text("回答") : L10n.text("其他回答")
                            Group {
                                if question.secret { SecureField(label, text: request.answer(question)) }
                                else if question.multiline {
                                    TextField(label, text: request.answer(question), axis: .vertical).lineLimit(3...10)
                                } else { TextField(label, text: request.answer(question)) }
                            }.textFieldStyle(.roundedBorder)
                        }
                    }
                }
                let answers = request.answers
                let missing = answers.firstIndex { $0.values.isEmpty }
                if let missing {
                    Text(L10n.text("请先回答第 {value} 题", missing + 1)).font(.caption).foregroundStyle(.secondary)
                }
                reasonLine
                HStack {
                    cancel
                    Spacer()
                    Button(L10n.text("提交回答")) { reply(.answers(answers: request.answers)) }
                        .buttonStyle(.borderedProminent).disabled(missing != nil || answers.isEmpty)
                        .accessibilityIdentifier("interaction-submit")
                }
            }
            if let title = request.progressTitle {
                ProgressView(title).controlSize(.small)
            } else if let failure = request.failure {
                FailureView(text: failure)
            }
        }
        .disabled(busy || request.submitted || !request.canReply)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var reasonLine: some View {
        if let reason = request.replyReason {
            Text(L10n.diagnostic(reason)).font(.caption).foregroundStyle(.secondary)
        }
    }

    private var cancel: some View {
        Button(request.asynchronous ? L10n.text("忽略") : L10n.text("取消请求"), role: .destructive) { reply(.cancel) }
    }

    @ViewBuilder private func decisions(_ options: [InteractionOption]) -> some View {
        ForEach(options, id: \.id) { option in
            Button(option.displayLabel) { reply(.decision(optionId: option.id)) }
                .buttonStyle(.bordered)
        }
        if !options.contains(where: { $0.approvalKind == .cancel }) { cancel }
    }
}

struct ConversationRequestSheet: View {
    @ObservedObject var model: ConversationModel
    @ObservedObject var request: ConversationRequest
    let later: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    Text(request.title).font(.headline).textSelection(.enabled)
                    InteractionView(request: request, busy: model.composer.discardingDraft) {
                        model.reply(request, $0)
                    }
                }.padding(20)
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(request.asynchronous ? L10n.text("稍后回答") : L10n.text("关闭")) {
                        if request.asynchronous { later() }
                        dismiss()
                    }
                }
            }
        }
        .onChange(of: model.requests.contains { $0 === request } && !request.hiddenWhileSubmitting) { _, live in
            if !live { dismiss() }
        }
    }
}

struct ConversationRequestCard: View {
    @ObservedObject var request: ConversationRequest
    let remaining: Int
    let busy: Bool
    let open: () -> Void
    let next: () -> Void
    let reply: (RuntimeInteractionReply) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Button(action: open) {
                    Label(request.parentOnly ? L10n.text("去父会话回答") : request.title,
                          systemImage: request.parentOnly ? "arrow.turn.up.left" : "hand.raised")
                        .font(.subheadline.weight(.semibold)).multilineTextAlignment(.leading)
                }
                Spacer(minLength: 4)
                if remaining > 0 {
                    Button(L10n.text("另有 {value} 项", remaining), action: next)
                        .font(.footnote).accessibilityIdentifier("interaction-next")
                } else if request.asynchronous && !request.parentOnly {
                    Text(L10n.text("可稍后回答")).font(.caption).foregroundStyle(.secondary)
                }
            }
            if request.inline {
                InteractionView(request: request, busy: busy, reply: reply)
            } else {
                Button(action: open) {
                    HStack {
                        Text(request.detail).lineLimit(2).multilineTextAlignment(.leading)
                        Spacer(minLength: 4)
                        Image(systemName: "chevron.right").font(.caption)
                    }.font(.callout).contentShape(Rectangle())
                }.buttonStyle(.plain)
                if let reason = request.replyReason {
                    Text(L10n.diagnostic(reason)).font(.caption).foregroundStyle(.secondary)
                }
                if let failure = request.failure { FailureView(text: failure) }
                else if let title = request.progressTitle { ProgressView(title).controlSize(.small) }
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("runtime-interaction")
    }
}
