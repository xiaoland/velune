import SwiftUI
import UIKit

/// The menu stays accessible by touch when the hover actions are hidden.
struct MessageActionRow: View {
    @Environment(\.transcriptPointerHover) private var pointerHover
    let timestamp: Int64?
    let copy: () -> Void
    var edit: (() -> Void)?
    var fork: (() -> Void)?
    var details: (() -> Void)?
    let visible: Bool
    var menu: (() -> [UIAction])?
    /// The always-visible menu sits on the message's own edge, so hidden hover
    /// actions never push it away from the text it belongs to.
    var leading = false

    var body: some View {
        HStack(spacing: 0) {
            if leading { menuButton }
            hoverActions
            if !leading { menuButton }
        }
        // The symbol is centred in a 36pt target; align the symbol, not the target.
        .padding(.leading, leading ? -10 : 0)
    }

    @ViewBuilder private var menuButton: some View {
        if let menu {
            ConversationActionMenu(title: L10n.text("消息操作"), symbol: "ellipsis.circle",
                                   symbolOnly: true, actions: menu)
        }
    }

    private var hoverActions: some View {
        let visible = pointerHover?.inside ?? self.visible
        return HStack(spacing: 0) {
            if let timestamp { Text(messageTime(timestamp)).font(.caption).foregroundStyle(.secondary).padding(.trailing, 4) }
            ActionButton(symbol: "doc.on.doc", label: L10n.text("复制消息"), action: copy)
            if let edit { ActionButton(symbol: "pencil", label: L10n.text("编辑消息…"), action: edit) }
            if let fork { ActionButton(symbol: "arrow.triangle.branch", label: L10n.text("从此轮分叉…"), action: fork) }
            if let details { ActionButton(symbol: "info.circle", label: L10n.text("本轮执行详情"), action: details) }
        }
        .opacity(visible ? 1 : 0)
        .allowsHitTesting(visible)
        .animation(.easeOut(duration: 0.12), value: visible)
    }
}

private struct ActionButton: View {
    @Environment(\.transcriptPointerHover) private var pointerHover
    let symbol: String
    let label: String
    let action: () -> Void
    var body: some View {
        if pointerHover != nil {
            TranscriptPointerButton(symbol: symbol, label: label, action: action)
                .frame(width: 30, height: 26)
        } else {
            Button(action: action) {
                Image(systemName: symbol).font(.caption)
                    .frame(minWidth: 30, minHeight: 26).contentShape(Rectangle())
            }
            .buttonStyle(.plain).quietHover()
            .accessibilityLabel(label).help(label)
        }
    }
}

/// Local time: `HH:mm` today, `MM-dd HH:mm` this year, otherwise with the year.
func messageTime(_ unixMs: Int64, now: Date = .now, calendar: Calendar = .current) -> String {
    let date = Date(timeIntervalSince1970: TimeInterval(unixMs) / 1000)
    let format: String
    if calendar.isDate(date, inSameDayAs: now) { format = "HH:mm" }
    else if calendar.component(.year, from: date) == calendar.component(.year, from: now) { format = "MM-dd HH:mm" }
    else { format = "yyyy-MM-dd HH:mm" }
    let formatter = DateFormatter()
    formatter.calendar = calendar; formatter.timeZone = calendar.timeZone
    formatter.locale = Locale(identifier: "en_US_POSIX"); formatter.dateFormat = format
    return formatter.string(from: date)
}

/// UIKit keeps the native pointer, keyboard and menu interaction inside a hosted message.
struct ConversationActionMenu: UIViewRepresentable {
    let title: String
    let symbol: String
    var symbolOnly = false
    let actions: () -> [UIAction]

    final class Coordinator {
        var actions: () -> [UIAction] = { [] }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UIButton {
        let button = UIButton(type: .system)
        button.showsMenuAsPrimaryAction = true
        button.isPointerInteractionEnabled = true
        button.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak coordinator = context.coordinator] complete in
            complete(coordinator?.actions() ?? [])
        }])
        return button
    }

    func updateUIView(_ button: UIButton, context: Context) {
        context.coordinator.actions = actions
        button.accessibilityLabel = title
        if symbolOnly {
            button.configuration = .messageAction(symbol: symbol)
            return
        }
        var configuration = UIButton.Configuration.plain()
        configuration.title = title
        configuration.image = UIImage(systemName: symbol)
        configuration.imagePadding = 5
        configuration.contentInsets = .init(top: 4, leading: 6, bottom: 4, trailing: 6)
        button.configuration = configuration
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UIButton, context: Context) -> CGSize? {
        if symbolOnly { return CGSize(width: 36, height: 30) }
        return uiView.sizeThatFits(CGSize(width: proposal.width ?? 600, height: proposal.height ?? 44))
    }
}
