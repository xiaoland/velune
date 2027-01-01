import SwiftUI

enum ConversationPanel: String, CaseIterable, Codable {
    case outline = "大纲"
    case agents = "关联代理"
    case tasks = "后台任务"

    var title: String { L10n.text(rawValue) }
    var symbol: String {
        switch self {
        case .outline: "list.bullet.indent"
        case .agents: "person.2"
        case .tasks: "clock.arrow.circlepath"
        }
    }
}

/// The inspector beside the panes: the outline, the linked agents or the
/// background tasks of the focused conversation, in the look of the list on
/// the other side.
struct ConversationInspector: View {
    @ObservedObject var model: ConversationModel
    let active: [ConversationActivityFact]
    /// The agent reports background tasks: Pi, Claude Code and Codex.
    var supportsTasks = false
    @Binding var panel: ConversationPanel
    let jump: (String) -> Void
    let open: (String, Bool) -> Void
    let close: () -> Void
    @Environment(\.supportsMultipleWindows) private var supportsMultipleWindows
    @Environment(\.horizontalSizeClass) private var sizeClass
    @State private var completedExpanded = false
    @State private var selectedEntry: String?
    var body: some View {
        VStack(spacing: 0) {
            // Beside the panes the toolbar's panel buttons choose the panel, so
            // the column only names it. A sheet on a narrow window hides the
            // toolbar: there it switches panels and offers a way out.
            if sizeClass == .compact {
                HStack(spacing: 8) {
                    Picker(L10n.text("会话面板"), selection: $panel) {
                        ForEach(ConversationPanel.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .pickerStyle(.segmented).labelsHidden()
                    Button(L10n.text("完成"), action: close).fontWeight(.semibold)
                }
                .padding(.horizontal, 14).padding(.top, 10).padding(.bottom, 6)
            } else {
                Text(panel.title).font(.headline)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16).padding(.top, 12).padding(.bottom, 4)
                    .accessibilityAddTraits(.isHeader)
            }
            if panel == .outline { outline }
            else if panel == .tasks { tasks }
            else { agents }
        }
        .background { Button(L10n.text("关闭面板"), action: close).keyboardShortcut(.cancelAction).hidden() }
        .onChange(of: model.snapshot?.conversation.id) { _, _ in completedExpanded = false; selectedEntry = nil }
    }
    @ViewBuilder private var tasks: some View {
        if supportsTasks, let shown = model.snapshot, !model.isNew {
            BackgroundTasksPanel(client: model.client, peer: model.peer, runtimeID: shown.contextRuntimeId,
                                 conversationID: shown.conversation.id, open: open)
                .id(model.peer + "|" + shown.contextRuntimeId + "|" + shown.conversation.id)
        } else {
            PanelEmpty(title: L10n.text("此会话的代理不提供后台任务"), symbol: "terminal")
        }
    }

    /// The user messages, as the Mac's outline lists them; choosing one goes there.
    private var outline: some View {
        let entries = model.snapshot?.transcriptOutline ?? []
        return VStack(spacing: 0) {
            ScrollViewReader { proxy in
                List(selection: $selectedEntry) {
                    ForEach(entries, id: \.id) { item in
                        Text(model.message(item.messageId)?.plainText.nonEmpty ?? L10n.text("用户消息"))
                            .font(.callout).lineLimit(3)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 3)
                            .tag(item.id)
                    }
                }
                .listStyle(.sidebar).scrollContentBackground(.hidden)
                .onChange(of: selectedEntry) { _, id in if let id { jump(id) } }
                .contextMenu(forSelectionType: String.self) { _ in EmptyView() } primaryAction: { ids in if let id = ids.first { jump(id) } }
                .task(id: entries.last?.id) {
                    try? await Task.sleep(for: .milliseconds(30))
                    if let last = entries.last?.id { proxy.scrollTo(last, anchor: .bottom) }
                }
            }
            .overlay { if entries.isEmpty { PanelEmpty(title: L10n.text("没有用户消息"), symbol: "list.bullet") } }
            if !entries.isEmpty {
                Text(L10n.text("{value} 条用户消息", String(entries.count))).font(.caption).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 18).padding(.vertical, 10)
            }
            if let usage = model.snapshot?.usage, usage.sessionTokens != nil || usage.sessionCostMicroUsd != nil {
                VStack(alignment: .leading, spacing: 3) {
                    if let tokens = conversationTokenDisplay(usage: usage) {
                        LabeledContent(L10n.text("累计 Token"), value: L10n.text(tokens.shown))
                            .contextMenu { Button(L10n.text("复制")) { UIPasteboard.general.string = tokens.exact } }
                    }
                    if let cost = usage.sessionCostMicroUsd {
                        LabeledContent(usage.costComplete ? L10n.text("费用估算") : L10n.text("已知部分的费用估算"),
                                       value: (Double(cost) / 1_000_000).formatted(.currency(code: "USD").precision(.fractionLength(2...6))))
                    }
                }
                .font(.caption).foregroundStyle(.secondary)
                .padding(.horizontal, 18).padding(.bottom, 10)
            }
        }
        .accessibilityIdentifier("conversationOutline")
    }
    private var agents: some View {
        let activeIDs = Set(active.lazy.filter { $0.needsAttention || isWorking($0) }.map(\.conversationId))
        let parent = model.requests.contains(where: \.parentOnly) ? nil : model.snapshot?.conversation.parentConversationId
        return List {
            if let parent {
                Section(L10n.text("父会话")) { agent(parent, L10n.text("打开父会话"), failed: false) }
            }
            if let children = model.snapshot?.subAgents, !children.isEmpty {
                let working = children.filter { activeIDs.contains($0.conversationId) }
                let completed = children.filter { !activeIDs.contains($0.conversationId) }
                Section(L10n.text("子代理")) {
                    ForEach(working, id: \.conversationId) { agent($0.conversationId, $0.title, failed: $0.failed) }
                    if !completed.isEmpty {
                        DisclosureGroup(L10n.text("已结束（{value}）", String(completed.count)), isExpanded: $completedExpanded) {
                            ForEach(completed, id: \.conversationId) { agent($0.conversationId, $0.title, failed: $0.failed) }
                        }
                    }
                }
            }
            if let collaborators = model.snapshot?.collaborators, !collaborators.isEmpty {
                Section(L10n.text("协作")) {
                    ForEach(collaborators, id: \.conversationId) { other in
                        agent(other.conversationId, other.title, failed: false,
                              detail: [other.runtimeName, other.contacted && other.contactedBy ? L10n.text("互相联系") : other.contacted ? L10n.text("本会话联系了它") : L10n.text("它联系了本会话")].compactMap { $0 }.joined(separator: L10n.text("，")))
                    }
                }
            }
        }
        .listStyle(.sidebar).scrollContentBackground(.hidden)
        .overlay {
            if parent == nil && model.snapshot?.subAgents.isEmpty != false && model.snapshot?.collaborators.isEmpty != false {
                PanelEmpty(title: L10n.text("没有关联代理"), detail: L10n.text("子代理 与协作会话会列在这里。"), symbol: "person.2")
            }
        }.accessibilityIdentifier("linkedAgents")
    }
    private func isWorking(_ activity: ConversationActivityFact) -> Bool {
        activity.running
    }

    private func agent(_ id: String, _ title: String, failed: Bool, detail: String? = nil) -> some View {
        let activity = active.first { $0.conversationId == id }
        return Button { open(id, false) } label: {
            HStack(alignment: .top, spacing: 10) {
                Group {
                    if let activity, activity.needsAttention { Image(systemName: "hand.raised.fill").foregroundStyle(.orange).accessibilityLabel(L10n.text("等待回复")) }
                    else if let activity, isWorking(activity) { ProgressView().controlSize(.small).accessibilityLabel(L10n.text("正在运行")) }
                    else { Image(systemName: failed ? "exclamationmark.circle" : "checkmark.circle").foregroundStyle(failed ? .red : .secondary).accessibilityLabel(failed ? L10n.text("执行失败") : L10n.text("已结束")) }
                }.frame(width: 18)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title.isEmpty ? L10n.text("未命名会话") : title).font(.callout).foregroundStyle(.primary).lineLimit(2)
                    if let detail { Text(detail).font(.caption).foregroundStyle(.secondary) }
                }
            }.padding(.vertical, 3)
        }.contextMenu {
            Button(L10n.text("打开会话")) { open(id, false) }
            if supportsMultipleWindows { Button(L10n.text("在新窗口中打开")) { open(id, true) } }
        }
    }
}

/// A panel with nothing to list: quieter than a full-screen empty state.
struct PanelEmpty: View {
    let title: String
    var detail: String?
    let symbol: String
    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: symbol).font(.title2).foregroundStyle(.tertiary)
            Text(title).font(.headline).foregroundStyle(.secondary)
            if let detail { Text(detail).font(.caption).foregroundStyle(.tertiary).multilineTextAlignment(.center) }
        }
        .padding(24)
    }
}

extension String {
    var nonEmpty: String? { isEmpty ? nil : self }
}

extension DeliveredMessage {
    var plainText: String {
        blocks.compactMap { if case .text(let text) = $0 { return text }; return nil }.joined(separator: "\n")
    }
}
