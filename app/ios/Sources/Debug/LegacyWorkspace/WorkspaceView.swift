#if DEBUG
import SwiftUI

struct WorkspaceView: View {
    @StateObject private var controller: WorkspaceController
    @Binding var pendingURL: URL?
    @Environment(\.scenePhase) private var phase

    init(windowStore: WindowStore, pendingURL: Binding<URL?>) {
        _controller = StateObject(wrappedValue: WorkspaceController(windowStore: windowStore))
        _pendingURL = pendingURL
    }

    private struct Feeds: Equatable { let active: Bool; let peers: [String] }

    var body: some View {
        WorkspaceShell(controller: controller, windowStore: controller.windowStore, lists: controller.lists)
            .task(id: Feeds(active: phase == .active, peers: controller.lists.browsers.map(\.peer))) {
                guard phase == .active else { return }
                await controller.followChanges()
            }
            .task(id: controller.lists.query) {
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
                await controller.lists.runSearch()
            }
            .task(id: pendingURL) {
                guard let url = pendingURL else { return }
                pendingURL = nil
                controller.resolve(url)
            }
            .environment(\.openURL, OpenURLAction { url in
                guard url.scheme?.lowercased() == "agents" else { return .systemAction }
                controller.resolve(url); return .handled
            })
    }
}

struct WorkspaceShell: View {
    @ObservedObject var controller: WorkspaceController
    @ObservedObject var windowStore: WindowStore
    @ObservedObject var lists: DeviceLists
    @FocusState private var searchFocused: Bool
    @State private var columns = NavigationSplitViewVisibility.all
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow
    @Environment(\.supportsMultipleWindows) private var supportsMultipleWindows
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.scenePhase) private var phase

    @State private var fillsScreen = false

    var body: some View {
        NavigationSplitView(columnVisibility: $columns) {
            ConversationSidebar(lists: lists, windowStore: windowStore, actions: controller.sidebarActions, searchFocused: $searchFocused)
                .navigationTitle(windowStore.filterTitle)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar(removing: .title)
                // Its button joins back and forward in the detail toolbar:
                // a lone glass button reads as a stray.
                .toolbar(removing: .sidebarToggle)
                // With its button gone the sidebar's bar is empty: it only
                // keeps room for the window controls, which a window filling
                // the screen does not show.
                .toolbar(fillsScreen ? .hidden : .automatic, for: .navigationBar)
                .navigationSplitViewColumnWidth(min: 220, ideal: 270, max: 380)
                .sidebarBottomBar {
                    SidebarBottomBar(windowStore: windowStore, manage: { controller.perform(.devices) }, showProblems: { controller.problems = true })
                }
                .ignoresSafeArea(.keyboard)
        } detail: {
            EditorArea(controller: controller, windowStore: windowStore)
                .toolbar { detailToolbar }
                .navigationTitle(windowStore.currentModel?.title ?? "Velune")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar(removing: .title)
                .inspector(isPresented: $controller.inspectorVisible) { inspector }
        }
        .overlay(alignment: .top) { palette }
        .onGeometryChange(for: CGSize.self) { proxy in
            let insets = proxy.safeAreaInsets
            return CGSize(width: proxy.size.width + insets.leading + insets.trailing,
                          height: proxy.size.height + insets.top + insets.bottom)
        } action: { size in
            let screen = UIApplication.shared.connectedScenes.lazy.compactMap { ($0 as? UIWindowScene)?.screen.bounds.size }.first
            fillsScreen = screen.map { abs($0.width - size.width) < 1 && abs($0.height - size.height) < 1 } ?? false
        }
        .sheet(isPresented: $controller.shortcutHelp) { ShortcutHelpView() }
        .sheet(isPresented: $controller.problems) { ProblemsView() }
        .sheet(isPresented: Binding(get: { controller.linkMatches != nil }, set: { if !$0 { controller.linkMatches = nil } })) { linkMatches }
        .background {
            ForEach(lists.browsers, id: \.peer) { browser in
                Color.clear.modifier(ConversationManagementDialogs(browser: browser) { controller.closeTabs(showing: $0, on: browser.peer) })
            }
        }
        .sheet(isPresented: $controller.managingDevices) { DevicesView(windowStore: windowStore, lists: lists) }
        .focusedSceneObject(controller)
        .onChange(of: phase, initial: true) { _, value in if value == .active { WorkspaceController.current = controller } }
        .onAppear {
            WorkspaceController.current = controller
            controller.openWindow = { [openWindow] route in openWindow(id: "workspace", value: route) }
            controller.dismissWindow = { [dismissWindow] in dismissWindow() }
            controller.supportsMultipleWindows = supportsMultipleWindows
        }
        .onChange(of: controller.sidebarVisible) { _, visible in
            withAnimation { columns = visible ? .all : .detailOnly }
        }
        .onChange(of: columns) { _, value in
            let visible = value != .detailOnly
            if controller.sidebarVisible != visible { controller.sidebarVisible = visible }
        }
        .onChange(of: controller.searchFocusRequest) { _, _ in searchFocused = true }
    }


    // MARK: Detail

    @ToolbarContentBuilder private var detailToolbar: some ToolbarContent {
        // Grouped by what they act on, each group one piece of glass on
        // iPadOS 26 and none alone: the window's list and history with the
        // data on show, the conversation's side panels, the window's panes.
        ToolbarItemGroup(placement: .topBarLeading) {
            Button { controller.perform(.showList) } label: { Label(L10n.text("会话列表"), systemImage: "sidebar.leading") }
                .help(L10n.text("显示／隐藏会话列表"))
            Button { controller.perform(.back) } label: { Label(L10n.text("后退"), systemImage: "chevron.left") }
                .disabled(!windowStore.canGoBack).help(L10n.text("回到之前查看的会话（⌃[）"))
            Button { controller.perform(.forward) } label: { Label(L10n.text("前进"), systemImage: "chevron.right") }
                .disabled(!windowStore.canGoForward).help(L10n.text("前往后退前的会话（⌃]）"))
            Button { controller.perform(.reload) } label: { Label(L10n.text("重新读取"), systemImage: "arrow.clockwise") }
                .help(L10n.text("重新读取会话、列表与模型（⌘R）"))
        }
        // An open inspector beside the panes carries these in its own bar:
        // over the detail they straddled its edge.
        if !inspectorBeside {
            ToolbarItemGroup(placement: .topBarTrailing) { panelButtons }
            if #available(iOS 26, *) { ToolbarSpacer(.fixed, placement: .topBarTrailing) }
        }
        ToolbarItemGroup(placement: .topBarTrailing) {
            Menu {
                Button(L10n.text("向右拆分"), systemImage: "rectangle.split.2x1") { controller.perform(.splitRight) }.disabled(!controller.canPerform(.splitRight))
                Button(L10n.text("向下拆分"), systemImage: "rectangle.split.1x2") { controller.perform(.splitDown) }.disabled(!controller.canPerform(.splitDown))
                if windowStore.layout.isSplit { Button(L10n.text("关闭分屏"), systemImage: "xmark.rectangle") { controller.perform(.closeSplit) } }
            } label: {
                Label(L10n.text("拆分"), systemImage: windowStore.layout.axis == .vertical && windowStore.layout.isSplit ? "rectangle.split.1x2" : "rectangle.split.2x1")
            } primaryAction: { controller.perform(.splitRight) }
            .help(L10n.text("在右侧拆分出新面板（⌘D）；长按选择方向"))
            moreMenu
        }
    }

    /// The inspector sits beside the panes, not over them as a sheet.
    private var inspectorBeside: Bool { controller.inspectorVisible && sizeClass != .compact }

    @ViewBuilder private var panelButtons: some View {
        Button { controller.togglePanel(.outline) } label: {
            Label(L10n.text("会话大纲"), systemImage: "list.bullet")
        }
        .tint(panelShown(.outline) ? .accentColor : .primary)
        .disabled(windowStore.currentModel == nil).help(L10n.text("会话大纲（⌘2）"))
        Button { controller.togglePanel(.agents) } label: {
            Label(L10n.text("关联代理"), systemImage: "person.2")
        }
        .tint(panelShown(.agents) ? .accentColor : .primary)
        .disabled(windowStore.currentModel == nil).help(L10n.text("关联代理（⌘4）"))
        Button { controller.togglePanel(.tasks) } label: {
            Label(L10n.text("后台任务"), systemImage: "terminal")
        }
        .tint(panelShown(.tasks) ? .accentColor : .primary)
        .disabled(windowStore.currentModel == nil).help(L10n.text("后台任务"))
    }

    private var moreMenu: some View {
        Menu {
            let model = windowStore.currentModel
            Section {
                Button(L10n.text("打开会话…"), systemImage: "magnifyingglass") { controller.perform(.openConversation) }
                Button(L10n.text("命令…"), systemImage: "command") { controller.perform(.commandPalette) }
            }
            if let model, let snapshot = model.snapshot {
                Section {
                    Button(L10n.text("继续"), systemImage: "play") { controller.perform(.continueTurn) }.disabled(!controller.canPerform(.continueTurn))
                    Button(L10n.text("压缩上下文"), systemImage: "arrow.down.right.and.arrow.up.left") { controller.perform(.compactContext) }.disabled(!controller.canPerform(.compactContext))
                    Button(L10n.text("停止全部后台工作"), systemImage: "stop.circle") { controller.perform(.stopSubAgents) }.disabled(!controller.canPerform(.stopSubAgents))
                    switch snapshot.followUp.controlHandoff {
                    case .canRelease: Button(L10n.text("释放会话控制权"), systemImage: "lock.open") { model.releaseControl() }.disabled(model.busy)
                    case .released: Button(L10n.text("恢复 Velune 执行")) { model.reclaimControl() }.disabled(model.busy)
                    case .releasing: Button(L10n.text("取消交接")) { model.reclaimControl() }.disabled(model.busy)
                    case nil: EmptyView()
                    }
                }
            }
            Section {
                if supportsMultipleWindows {
                    Button(L10n.text("新建窗口"), systemImage: "macwindow.badge.plus") { controller.perform(.newWindow) }
                    if controller.canPerform(.moveTabToNewWindow) {
                        Button(L10n.text("将标签页移到新窗口"), systemImage: "rectangle.portrait.and.arrow.right") { controller.perform(.moveTabToNewWindow) }
                    }
                }
                Button(L10n.text("问题"), systemImage: "exclamationmark.triangle") { controller.perform(.problems) }
                Button(L10n.text("快捷键速查"), systemImage: "keyboard") { controller.perform(.shortcutHelp) }
            }
        } label: { Label(L10n.text("更多"), systemImage: "ellipsis.circle") }
    }

    /// The open panel's toolbar button is tinted: it names the panel the
    /// column shows and closes it.
    private func panelShown(_ panel: ConversationPanel) -> Bool {
        controller.inspectorVisible && controller.inspectorPanel == panel
    }

    @ViewBuilder private var inspector: some View {
        if let model = windowStore.currentModel {
            let browser = controller.browser(for: model)
            let kind = browser?.runtimes.first { $0.id == model.snapshot?.contextRuntimeId }?.typeId
            ConversationInspector(model: model, active: browser?.active ?? [], supportsTasks: kind == .pi || kind == .claudeCode || kind == .codex166,
                                  panel: $controller.inspectorPanel, jump: { id in
                model.jump(to: id)
                if sizeClass == .compact { controller.inspectorVisible = false }
            }, open: { id, newWindow in
                if sizeClass == .compact { controller.inspectorVisible = false }
                controller.openLinked(id, newWindow: newWindow)
            }, close: { controller.inspectorVisible = false })
            .toolbar {
                if inspectorBeside { ToolbarItemGroup(placement: .topBarTrailing) { panelButtons } }
            }
            // The detail's trailing items join the panel buttons in this
            // column's bar: five buttons, about 292 pt of glass, which a
            // 300 pt column ran into its divider.
            .inspectorColumnWidth(min: 340, ideal: 350, max: 420)
            .presentationDetents([.medium, .large])
        } else {
            ContentUnavailableView(L10n.text("没有打开的会话"), systemImage: "list.bullet")
        }
    }

    @ViewBuilder private var palette: some View {
        if let mode = controller.palette {
            ZStack(alignment: .top) {
                Color.black.opacity(0.08).ignoresSafeArea().onTapGesture { controller.palette = nil }
                CommandPaletteView(prompt: controller.palettePrompt, items: controller.paletteItems(mode)) { controller.palette = nil }
                    .padding(.top, 70)
                    .id(mode == .commands ? "commands" : "\(mode)")
            }
            .ignoresSafeArea(.keyboard)
            .transition(.opacity)
        }
    }

    private var linkMatches: some View {
        NavigationStack {
            List(controller.linkMatches ?? [], id: \.target) { row in
                Button { controller.open(row); controller.linkMatches = nil } label: {
                    VStack(alignment: .leading) {
                        Text(row.listed.conversation.title.localizedText)
                        if lists.browsers.count > 1 { Text(lists.deviceName(row.peer)).font(.caption).foregroundStyle(.secondary) }
                    }
                }
            }
            .overlay { if controller.linkMatches?.isEmpty != false { ContentUnavailableView(L10n.text("没有找到匹配会话"), systemImage: "magnifyingglass") } }
            .navigationTitle(L10n.text("链接中的会话"))
            .toolbar { Button(L10n.text("关闭")) { controller.linkMatches = nil } }
        }
    }
}

private extension View {
    /// Floats the list's bottom bar over the list's end: on iPadOS 26 the
    /// rows fade under it as under the toolbar; before, it sits on the bar
    /// material.
    @ViewBuilder func sidebarBottomBar<Bar: View>(@ViewBuilder _ bar: () -> Bar) -> some View {
        if #available(iOS 26, *) { floatingBottomBar(bar) }
        else { safeAreaInset(edge: .bottom, spacing: 0) { bar().background(.bar) } }
    }
}

/// The list's bottom bar: the device the list shows and whether that
/// device is connected, with problems beside it while there are any. One
/// piece of glass holds both, split by a hairline, as the toolbar groups
/// its buttons.
struct SidebarBottomBar: View {
    @ObservedObject var windowStore: WindowStore
    let manage: () -> Void
    let showProblems: () -> Void

    var body: some View {
        HStack(spacing: 0) {
            DeviceFilterMenu(windowStore: windowStore, manage: manage)
            // Its own view: a repeated failure bumps the store, and that must
            // not rebuild the device menu beside it while it is open.
            ProblemsSegment(action: showProblems)
        }
        .frame(height: 44)
        .floatingSurface(Capsule(), interactive: true)
        .padding(.horizontal, 14).padding(.top, 6).padding(.bottom, 12)
    }
}

private struct ProblemsSegment: View {
    @ObservedObject var problems = ProblemStore.shared
    let action: () -> Void
    var body: some View {
        if !problems.items.isEmpty {
            Divider().frame(height: 22)
            Button(action: action) {
                Label("\(problems.items.count)", systemImage: "exclamationmark.triangle.fill")
                    .labelStyle(.titleAndIcon).font(.subheadline.weight(.medium).monospacedDigit())
                    .foregroundStyle(.orange)
            }
            .buttonStyle(BarSegmentStyle())
            .accessibilityLabel(L10n.text("问题（{value}）", problems.items.count))
            .help(L10n.text("问题（{value}）", problems.items.count))
        }
    }
}

/// One control inside a shared piece of glass: the glass gives the shape,
/// the segment its hit area and press feedback.
private struct BarSegmentStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, 14).frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.55 : 1)
    }
}

/// Chooses the device the list shows, as the Mac's list filter does; its
/// label carries the connection state the old status bar showed.
struct DeviceFilterMenu: View {
    @ObservedObject var windowStore: WindowStore
    let manage: () -> Void

    private var peers: [String] { windowStore.directory.peers.map(\.peerId).filter { $0 != "preview" } }
    private var shown: [String] { windowStore.filter.map { [$0] } ?? peers }
    private var title: String { windowStore.filter.map { windowStore.directory.deviceName($0) } ?? L10n.text("全部设备") }
    private var offline: [String] { shown.filter { !windowStore.directory.isConnected($0) } }
    private var state: Color {
        if shown.isEmpty || offline.count == shown.count { return .secondary }
        return offline.isEmpty ? .green : .orange
    }
    private var summary: String {
        if shown.isEmpty { return L10n.text("没有设备") }
        if shown.count == 1 { return windowStore.directory.status(shown[0]) }
        if offline.isEmpty { return L10n.text("{value} 台设备已连接", shown.count) }
        return L10n.text("{value} 台设备未连接", offline.count)
    }

    var body: some View {
        Menu {
            Picker(L10n.text("显示"), selection: $windowStore.filter) {
                Text(L10n.text("全部设备")).tag(String?.none)
                ForEach(peers, id: \.self) { peer in
                    let status = windowStore.directory.status(peer)
                    Text(windowStore.directory.isConnected(peer) ? windowStore.directory.deviceName(peer) : "\(windowStore.directory.deviceName(peer)) · \(status)").tag(Optional(peer))
                }
            }
            .pickerStyle(.inline)
            Divider()
            Button(L10n.text("管理设备…"), systemImage: "desktopcomputer", action: manage)
        } label: {
            HStack(spacing: 7) {
                Circle().fill(state).frame(width: 7, height: 7)
                DeviceNameText(windowStore: windowStore, peer: windowStore.filter)
                Spacer(minLength: 0)
                Image(systemName: "chevron.up.chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity)
            .font(.subheadline.weight(.medium)).foregroundStyle(.primary)
        }
        .buttonStyle(BarSegmentStyle())
        .accessibilityLabel(L10n.text("显示的设备：{0}，{1}", title, summary))
        .help(summary)
    }
}

/// A device's name in tight places. A name two devices share carries an id
/// suffix (“名称（8fcc7d58）”): shown, dimmed, when it fits, and dropped
/// before the name itself is cut.
struct DeviceNameText: View {
    let windowStore: WindowStore
    let peer: String?

    var body: some View {
        let name = peer.map { windowStore.directory.configuredDeviceName($0) } ?? L10n.text("全部设备")
        let suffix = peer.flatMap { windowStore.directory.duplicateDeviceIdentifier($0) }
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 5) {
                Text(name)
                if let suffix { Text(suffix).foregroundStyle(.secondary) }
            }.fixedSize()
            Text(name).lineLimit(1)
        }
    }
}
#endif
