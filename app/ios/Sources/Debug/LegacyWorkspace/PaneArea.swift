#if DEBUG
import SwiftUI
import UniformTypeIdentifiers


struct EditorArea: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore

    var body: some View {
        let layout = windowStore.layout
        GridNode(controller: controller, windowStore: windowStore, node: layout.grid, path: [], layout: layout)
            .floatingBottomBar {
                if let model = windowStore.currentModel {
                    ComposerArea(model: model, controller: controller, split: layout.isSplit)
                }
            }
    }
}

private struct GridNode: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    let node: PaneLayout
    let path: [Int]
    let layout: WorkspaceLayout

    var body: some View {
        switch node {
        case .pane(let id):
            if let group = layout.groups.first(where: { $0.id == id }) {
                PaneView(controller: controller, windowStore: windowStore, group: group, focused: id == layout.focused, split: layout.isSplit)
            }
        case .split(let split):
            SplitNode(controller: controller, windowStore: windowStore, split: split, path: path, layout: layout)
        }
    }
}

private struct SplitNode: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    let split: PaneSplit
    let path: [Int]
    let layout: WorkspaceLayout
    @State private var live: [Double]?
    @State private var start: [Double]?
    private let line: CGFloat = 1
    private var horizontal: Bool { split.axis == .horizontal }

    var body: some View {
        GeometryReader { geometry in
            let total = horizontal ? geometry.size.width : geometry.size.height
            let room = max(0, total - line * CGFloat(split.children.count - 1))
            let shares = live.flatMap { $0.count == split.children.count ? $0 : nil } ?? split.fractions
            let stack = horizontal ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
            stack {
                ForEach(Array(split.children.enumerated()), id: \.element.paneIDs) { index, child in
                    if index > 0 { divider(index, room: room) }
                    GridNode(controller: controller, windowStore: windowStore, node: child, path: path + [index], layout: layout)
                        .frame(width: horizontal ? room * shares[index] : nil, height: horizontal ? nil : room * shares[index])
                }
            }
        }
    }

    private func divider(_ index: Int, room: CGFloat) -> some View {
        Rectangle().fill(Color(.separator))
            .frame(width: horizontal ? line : nil, height: horizontal ? nil : line)
            .overlay {
                Color.clear
                    .frame(width: horizontal ? 16 : nil, height: horizontal ? nil : 16)
                    .contentShape(Rectangle())
                    .gesture(DragGesture(minimumDistance: 2).onChanged { value in
                        let base = start ?? split.fractions
                        if start == nil { start = base }
                        let moved = Double((horizontal ? value.translation.width : value.translation.height) / max(room, 1))
                        let pair = base[index - 1] + base[index]
                        let minimum = min(Double(240 / max(room, 1)), pair / 2)
                        let first = min(max(base[index - 1] + moved, minimum), pair - minimum)
                        var next = base
                        next[index - 1] = first; next[index] = pair - first
                        live = next
                    }.onEnded { _ in
                        if let live { windowStore.resize(at: path, fractions: live) }
                        live = nil; start = nil
                    })
                    .onTapGesture(count: 2) { windowStore.resize(at: path, fractions: Array(repeating: 1, count: split.children.count)) }
                    .accessibilityLabel(L10n.text("调整分屏大小"))
            }
            .zIndex(1)
    }
}

struct PaneView: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    let group: PaneGroup
    let focused: Bool
    let split: Bool
    @State private var zone: PaneDropZone?
    @State private var size: CGSize = .zero

    var body: some View {
        VStack(spacing: 0) {
            PaneTabBar(controller: controller, windowStore: windowStore, group: group, focused: focused, split: split)
            ZStack {
                if let tab = group.shown {
                    TranscriptPane(model: windowStore.model(for: tab.target), controller: controller, focused: focused)
                        .id(tab.target)
                } else {
                    EmptyPane(controller: controller, windowStore: windowStore, group: group, split: split)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .simultaneousGesture(TapGesture().onEnded { windowStore.focus(group: group.id) })
            .onGeometryChange(for: CGSize.self) { $0.size } action: { size = $0 }
            .onDrop(of: [.plainText], delegate: PaneDropDelegate(controller: controller, windowStore: windowStore, group: group.id, size: size, zone: $zone))
            .overlay { if let zone { PaneDropHighlight(zone: zone) } }
        }
        .background(Color(.systemBackground))
    }
}

private struct PaneDropDelegate: DropDelegate {
    let controller: WorkspaceController
    let windowStore: WindowStore
    let group: UUID
    let size: CGSize
    @Binding var zone: PaneDropZone?

    func validateDrop(info: DropInfo) -> Bool { info.hasItemsConforming(to: [.plainText]) }

    func dropUpdated(info: DropInfo) -> DropProposal? {
        let x = info.location.x / max(size.width, 1), y = info.location.y / max(size.height, 1)
        let nearest = [(PaneEdge.leading, x), (.trailing, 1 - x), (.top, y), (.bottom, 1 - y)].min { $0.1 < $1.1 }!
        var next: PaneDropZone = nearest.1 < 0.25 ? .edge(nearest.0) : .center
        if case .edge = next, !windowStore.canSplit(tab: controller.draggingTab, beside: group) { next = .center }
        if zone != next { zone = next }
        return DropProposal(operation: .move)
    }

    func dropExited(info: DropInfo) { zone = nil }

    func performDrop(info: DropInfo) -> Bool {
        guard let zone, let provider = info.itemProviders(for: [.plainText]).first else { self.zone = nil; return false }
        self.zone = nil
        let controller = controller, group = group
        _ = provider.loadObject(ofClass: NSString.self) { item, _ in
            guard let text = (item as? NSString).map(String.init) else { return }
            Task { @MainActor in controller.accept(text, on: group, zone: zone) }
        }
        return true
    }
}

private struct PaneDropHighlight: View {
    let zone: PaneDropZone

    var body: some View {
        GeometryReader { geometry in
            let size = geometry.size
            let rect: CGRect = switch zone {
            case .center: CGRect(origin: .zero, size: size)
            case .edge(.leading): CGRect(x: 0, y: 0, width: size.width / 2, height: size.height)
            case .edge(.trailing): CGRect(x: size.width / 2, y: 0, width: size.width / 2, height: size.height)
            case .edge(.top): CGRect(x: 0, y: 0, width: size.width, height: size.height / 2)
            case .edge(.bottom): CGRect(x: 0, y: size.height / 2, width: size.width, height: size.height / 2)
            }
            RoundedRectangle(cornerRadius: 14)
                .fill(Color.accentColor.opacity(0.12))
                .strokeBorder(Color.accentColor.opacity(0.6), lineWidth: 2)
                .frame(width: max(0, rect.width - 12), height: max(0, rect.height - 12))
                .position(x: rect.midX, y: rect.midY)
        }
        .allowsHitTesting(false)
        .animation(.easeOut(duration: 0.12), value: zone)
    }
}

private struct EmptyPane: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    let group: PaneGroup
    let split: Bool
    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: "bubble.left.and.bubble.right").font(.system(size: 40, weight: .light)).foregroundStyle(.tertiary)
            Text(L10n.text("没有打开的会话")).font(.title3.weight(.semibold))
            Text(split ? L10n.text("从列表中选择会话、把标签页拖到这里，或新建会话。") : L10n.text("从列表中选择会话，或新建会话。"))
                .font(.callout).foregroundStyle(.secondary).multilineTextAlignment(.center)
            HStack(spacing: 10) {
                Button(L10n.text("新建会话")) { windowStore.focus(group: group.id); controller.newConversation(placement: .current) }
                    .prominentGlassButton().disabled(!controller.canPerform(.newConversation))
                Button(L10n.text("打开会话…")) { windowStore.focus(group: group.id); controller.palette = .conversations }.glassButton()
            }
            .controlSize(.large).padding(.top, 6)
        }
        .padding(24)
        .frame(maxWidth: 420)
    }
}

struct PaneTabBar: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    let group: PaneGroup
    let focused: Bool
    let split: Bool

    var body: some View {
        HStack(spacing: 2) {
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(Array(group.tabs.enumerated()), id: \.element.id) { index, tab in
                            TabItem(controller: controller, windowStore: windowStore, tab: tab, group: group, index: index,
                                    selected: tab.id == group.shown?.id, focused: focused, split: split)
                                .id(tab.id)
                        }
                    }
                    .padding(.horizontal, 8).padding(.vertical, 6)
                }
                .onChange(of: group.selected, initial: true) { _, id in
                    if let id { withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(id) } }
                }
            }
            Spacer(minLength: 0)
            if split && group.tabs.isEmpty {
                barButton("xmark", label: L10n.text("关闭分屏"), help: L10n.text("关闭这个分屏")) { windowStore.closeGroup(group.id) }
            }
            barButton("plus", label: L10n.text("新建标签页"), help: L10n.text("新建标签页（⌘T）")) {
                windowStore.focus(group: group.id); controller.newConversation(placement: .newTab)
            }
            .disabled(!controller.canPerform(.newTab))
        }
        .padding(.trailing, 6)
        .frame(height: 44)
        .contentShape(Rectangle())
        .contextMenu {
            Button(L10n.text("新建标签页"), systemImage: "plus") { windowStore.focus(group: group.id); controller.newConversation(placement: .newTab) }
            if split { Button(L10n.text("关闭分屏"), systemImage: "xmark.rectangle") { windowStore.closeGroup(group.id) } }
        }
        .dropDestination(for: String.self) { items, _ in
            guard let item = items.first else { return false }
            return controller.accept(item, on: group.id, zone: .center)
        }
    }

    private func barButton(_ symbol: String, label: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(.body.weight(.medium)).frame(width: 32, height: 32)
        }
        .buttonStyle(.borderless).quietHover(Circle())
        .accessibilityLabel(label).help(help)
    }
}

private struct TabItem: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    let tab: WorkspaceTab
    let group: PaneGroup
    let index: Int
    let selected: Bool
    let focused: Bool
    let split: Bool
    /// Read only by the close button: a hover change must not rebuild this
    /// view, whose body also builds the tab's context menu (an open menu was
    /// rebuilt as the pointer moved into it, flashing and losing its scroll).
    @State private var hover = TabHover()

    var body: some View {
        let browser = controller.lists.browser(tab.target.peer)
        let id = tab.target.conversation
        let listed = id.flatMap { browser?.listed($0) }
        let active = selected && (focused || !split)
        let activity = id.flatMap { browser?.activity($0, status: listed?.status ?? .read) }
        HStack(spacing: 6) {
            Group {
                if activity?.indicator == .waiting {
                    Image(systemName: "hand.raised.fill").foregroundStyle(.orange).imageScale(.small)
                } else if activity?.indicator == .running {
                    ProgressView().controlSize(.mini)
                } else if let label = activity?.indicator.label {
                    Image(systemName: "terminal").foregroundStyle(.secondary).imageScale(.small).help(label)
                } else if id == nil {
                    Image(systemName: "square.and.pencil").foregroundStyle(.secondary).imageScale(.small)
                }
                if activity?.unread == true {
                    Circle().fill(listed?.failed == true ? Color.red : Color.accentColor).frame(width: 7, height: 7)
                }
            }
            TabTitle(windowStore: windowStore, target: tab.target)
                .font(.subheadline.weight(active ? .semibold : .regular))
                .foregroundStyle(active ? .primary : .secondary)
                .lineLimit(1).truncationMode(.tail)
            Spacer(minLength: 0)
            TabCloseButton(hover: hover, selected: selected) { windowStore.close(tab: tab.id) }
        }
        .padding(.leading, 12).padding(.trailing, 6)
        .frame(minWidth: 128, maxWidth: 220, minHeight: 32, maxHeight: 32)
        .modifier(TabSurface(selected: selected, focused: focused || !split))
        .contentShape(Capsule())
        .hoverEffectDisabled()
        .onTapGesture { windowStore.select(tab: tab.id) }
        .onHover { hover.on = $0 }
        .help(controller.lists.browsers.count > 1 ? L10n.text("执行设备：{value}", windowStore.directory.deviceName(tab.target.peer)) : "")
        .draggable(controller.dragPayload(tab: tab.id)) {
            TabTitle(windowStore: windowStore, target: tab.target).font(.subheadline.weight(.medium))
                .padding(.horizontal, 14).padding(.vertical, 8)
                .background(.regularMaterial, in: Capsule())
        }
        .dropDestination(for: String.self) { items, _ in
            guard let item = items.first else { return false }
            return controller.accept(item, on: group.id, zone: .center, at: index)
        }
        .contextMenu {
            // The tab redraws with the window's state; an open menu is
            // rebuilt only when what it offers changed.
            TabMenu(controller: controller, windowStore: windowStore, tab: tab.id, target: tab.target, tabCount: group.tabs.count,
                    listed: listed, browser: browser).equatable()
        } preview: {
            ConversationMenuPreview(title: windowStore.existingModel(tab.target)?.title ?? tab.target.title,
                                    detail: [listed?.conversation.cwd.map { ($0 as NSString).lastPathComponent }].compactMap { $0 })
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
    }
}

@Observable private final class TabHover { var on = false }

private struct TabMenu: View, Equatable {
    let controller: WorkspaceController
    let windowStore: WindowStore
    let tab: UUID
    let target: ConversationTarget
    let tabCount: Int
    let listed: ListedConversation?
    let browser: ConversationBrowserModel?
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.tab == rhs.tab && lhs.target == rhs.target && lhs.tabCount == rhs.tabCount && lhs.listed == rhs.listed
            && lhs.browser === rhs.browser && lhs.controller === rhs.controller && lhs.windowStore === rhs.windowStore
    }
    var body: some View {
        Button(L10n.text("关闭标签页"), systemImage: "xmark") { windowStore.close(tab: tab) }
        Button(L10n.text("关闭其他标签页")) { windowStore.closeOtherTabs(tab) }.disabled(tabCount < 2)
        Divider()
        Button(L10n.text("向右拆分"), systemImage: "rectangle.split.2x1") { windowStore.moveToSplit(tab, axis: .horizontal) }
        Button(L10n.text("向下拆分"), systemImage: "rectangle.split.1x2") { windowStore.moveToSplit(tab, axis: .vertical) }
        if controller.supportsMultipleWindows && target.conversation != nil {
            Button(L10n.text("移到新窗口"), systemImage: "macwindow.badge.plus") { controller.openInNewWindow(target); windowStore.close(tab: tab) }
        }
        if let listed, let browser {
            Divider()
            ConversationManagementMenu(browser: browser, rows: [listed], actions: controller.sidebarActions)
        }
    }
}

private struct TabCloseButton: View {
    let hover: TabHover
    let selected: Bool
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            Image(systemName: "xmark").font(.caption2.weight(.bold)).frame(width: 20, height: 20)
                .contentShape(Circle())
        }
        .buttonStyle(.plain).quietHover(Circle())
        .opacity(selected || hover.on ? 1 : 0)
        .accessibilityLabel(L10n.text("关闭标签页")).help(L10n.text("关闭标签页（⌘W）"))
    }
}

/// The shown tab floats; the others sit on the bar.
private struct TabSurface: ViewModifier {
    let selected: Bool
    let focused: Bool
    func body(content: Content) -> some View {
        if selected { content.selectedTabSurface(focused: focused) } else { content }
    }
}

private struct TabTitle: View {
    @ObservedObject var windowStore: WindowStore
    let target: ConversationTarget
    var body: some View {
        if let model = windowStore.existingModel(target) { Live(model: model) } else { Text(target.title) }
    }
    private struct Live: View {
        @ObservedObject var model: ConversationModel
        var body: some View { Text(model.title) }
    }
}
#endif
