#if DEBUG
import SwiftUI

struct CommandPaletteView: View {
    let prompt: String
    let items: [PaletteItem]
    let close: () -> Void
    @State private var query = ""
    @State private var highlighted = 0
    @FocusState private var fieldFocused: Bool

    private var matches: [PaletteItem] {
        let text = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !text.isEmpty else { return items }
        let titled = items.filter { $0.title.lowercased().contains(text) }
        let aliased = items.filter { item in !titled.contains { $0.id == item.id } && (item.aliases + [item.detail ?? ""]).contains { $0.lowercased().contains(text) } }
        return titled + aliased
    }

    var body: some View {
        let shown = matches
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField(prompt, text: $query)
                    .textFieldStyle(.plain).font(.title3)
                    .focused($fieldFocused)
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                    .onSubmit { choose(shown) }
                    .onKeyPress(.downArrow) { move(1, shown.count); return .handled }
                    .onKeyPress(.upArrow) { move(-1, shown.count); return .handled }
                    .onKeyPress(.escape) { close(); return .handled }
                    .onKeyPress(.tab) { move(1, shown.count); return .handled }
            }
            .padding(.horizontal, 18).padding(.vertical, 14)
            Divider().padding(.horizontal, 12)
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(shown.enumerated()), id: \.element.id) { index, item in
                            row(item, highlighted: index == highlighted)
                                .id(index)
                                .onTapGesture { highlighted = index; choose(shown) }
                        }
                        if shown.isEmpty {
                            Text(L10n.text("没有匹配项")).foregroundStyle(.secondary).padding(20)
                        }
                    }.padding(8)
                }
                .frame(maxHeight: 380)
                .onChange(of: highlighted) { _, value in proxy.scrollTo(value) }
            }
        }
        .frame(width: 580)
        .clipShape(RoundedRectangle(cornerRadius: 26, style: .continuous))
        .floatingSurface(RoundedRectangle(cornerRadius: 26, style: .continuous), dense: true)
        .shadow(color: .black.opacity(0.12), radius: 30, y: 12)
        .onAppear { fieldFocused = true; highlighted = items.firstIndex(where: \.checked) ?? 0 }
        .onChange(of: query) { _, _ in highlighted = 0 }
    }

    private func row(_ item: PaletteItem, highlighted: Bool) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "checkmark").opacity(item.checked ? 1 : 0).foregroundStyle(.tint).frame(width: 14)
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title).lineLimit(1)
                if let detail = item.detail, !detail.isEmpty { Text(detail).font(.caption).foregroundStyle(.secondary).lineLimit(1) }
            }
            Spacer(minLength: 8)
            if let shortcut = item.shortcut { Text(shortcut).font(.callout.monospaced()).foregroundStyle(.secondary) }
        }
        .opacity(item.enabled ? 1 : 0.45)
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(highlighted ? Color.accentColor.opacity(0.16) : .clear, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .contentShape(Rectangle())
    }

    private func move(_ delta: Int, _ count: Int) {
        guard count > 0 else { return }
        highlighted = (highlighted + delta + count) % count
    }
    private func choose(_ shown: [PaletteItem]) {
        guard shown.indices.contains(highlighted), shown[highlighted].enabled else { return }
        let item = shown[highlighted]
        close()
        DispatchQueue.main.async { item.action() }
    }
}

struct ShortcutHelpView: View {
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            List {
                ForEach(WorkspaceCommand.menuOrder, id: \.self) { menu in
                    let commands = WorkspaceCommand.interfaceCommands.filter { $0.menu == menu && $0.helpShortcutTitle != nil }
                    if !commands.isEmpty {
                        Section(L10n.text(menu.rawValue)) {
                            ForEach(commands) { command in
                                HStack {
                                    Text(command.tabPosition == nil ? command.title : L10n.text("转到组内第 1…8 个／最后一个标签页"))
                                    Spacer()
                                    Text(command.helpShortcutTitle ?? "").font(.callout.monospaced()).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
                Section(L10n.text("输入区")) {
                    shortcut(L10n.text("发送；运行中加入队列"), "↩")
                    shortcut(L10n.text("换行"), "⇧↩")
                    if let keys = WorkspaceCommand.steer.shortcutTitle { shortcut(L10n.text("插入正在运行的本轮"), keys) }
                }
                Section(L10n.text("会话列表")) {
                    shortcut(L10n.text("打开选中的会话"), "↑ ↓")
                    shortcut(L10n.text("重命名"), "↩")
                    shortcut(L10n.text("删除"), "⌘⌫")
                }
            }
            .navigationTitle(L10n.text("快捷键速查")).navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button(L10n.text("完成")) { dismiss() }.keyboardShortcut(.cancelAction) } }
        }
    }
    private func shortcut(_ title: String, _ keys: String) -> some View {
        HStack { Text(title); Spacer(); Text(keys).font(.callout.monospaced()).foregroundStyle(.secondary) }
    }
}
#endif
