#if DEBUG
import SwiftUI


struct ConversationSidebar: View {
    @ObservedObject var lists: DeviceLists
    @ObservedObject var windowStore: WindowStore
    let actions: SidebarActions
    var searchFocused: FocusState<Bool>.Binding
    @State private var selection = Set<SidebarRowID>()

    var body: some View {
        VStack(spacing: 0) {
            header
            if lists.showsArchived {
                HStack {
                    Label(L10n.text("已归档"), systemImage: "archivebox").font(.subheadline.weight(.semibold))
                    Spacer()
                    Button(L10n.text("返回")) { lists.setShowsArchived(false) }
                }.padding(.horizontal, 16).padding(.vertical, 6)
            }
            list
        }
        .onChange(of: windowStore.selected, initial: true) { _, _ in syncSelection() }
        .onChange(of: lists.listSections.map(\.id)) { _, _ in syncSelection() }
    }

    private var canCreate: Bool { lists.isPreview || lists.browsers.contains { $0.canCreate && !$0.enabledHarnesses.isEmpty } }

    private var header: some View {
        HStack(spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField(L10n.text("搜索会话"), text: $lists.query)
                    .textFieldStyle(.plain).focused(searchFocused)
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                    .submitLabel(.search)
                    .onKeyPress(.escape) { lists.query = ""; searchFocused.wrappedValue = false; return .handled }
                if !lists.query.isEmpty {
                    Button { lists.query = "" } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(.tertiary) }
                        .buttonStyle(.plain).accessibilityLabel(L10n.text("清除搜索"))
                }
            }
            .padding(.horizontal, 12).frame(height: 36)
            .background(Color(.tertiarySystemFill), in: Capsule())
            ListOptionsMenu(lists: lists)
            Button { actions.newConversation(nil, nil) } label: {
                Image(systemName: "square.and.pencil").frame(width: 32, height: 32)
            }
            .buttonStyle(.borderless).disabled(!canCreate)
            .accessibilityLabel(L10n.text("新建会话")).help(L10n.text("新建会话（⌘N）"))
        }
        .padding(.horizontal, 12).padding(.top, 4).padding(.bottom, 6)
    }

    private var list: some View {
        let sections = lists.listSections
        let feedback = lists.notices(hasResults: sections.contains { !$0.rows.isEmpty })
        return List(selection: $selection) {
            ForEach(feedback, id: \.id) { notice in noticeRow(notice) }
            // Each group's header is a row, as on the Mac: a sidebar section
            // header keeps a tall fixed height, so folded groups stood far apart.
            ForEach(sections) { section in
                groupHeader(section)
                    .padding(.top, section.id == sections.first?.id ? 0 : 8)
                    .selectionDisabled()
                if !section.collapsed {
                    ForEach(section.rows) { item in
                        let row = item.row
                        ConversationListRow(listed: row.listed, browser: row.browser,
                                            subtitle: item.subtitle, fork: item.fork,
                                            toggleFork: item.fork.map { node in { lists.setForkCollapsed(node.collapseKey, node.expanded) } })
                            .tag(item.id)
                            // Dropped on a pane's edge it opens beside it; on its tabs, among them.
                            .draggable(actions.dragPayload(row))
                            // A row's own menu, so it lifts a card with the
                            // whole title instead of the clipped cell. A row
                            // in the selection acts for the whole selection.
                            .contextMenu {
                                rowMenu(selection.contains(item.id) ? selection : [item.id])
                            } preview: {
                                ConversationMenuPreview(title: row.listed.conversation.title.localizedText,
                                                        detail: [lists.visible.count > 1 ? lists.deviceName(row.browser.peer) : nil,
                                                                 row.listed.conversation.cwd.map { ($0 as NSString).lastPathComponent }].compactMap { $0 })
                            }
                    }
                    if let notice = lists.pageNotice(section) {
                        noticeRow(notice).padding(.leading, SidebarLayout.titleInset)
                    }
                }
            }
            if lists.loaded && feedback.isEmpty && sections.allSatisfy(\.rows.isEmpty) &&
                (!lists.searching || lists.visible.allSatisfy(\.searchComplete)) {
                Group {
                    if lists.searching { Text(L10n.text("没有匹配的会话")) }
                    else if lists.showsArchived { Text(L10n.text("没有已归档的会话")) }
                    else { Text(L10n.text("没有会话")) }
                }.foregroundStyle(.secondary).selectionDisabled()
            }
        }
        .listStyle(.sidebar)
        .hardScrollEdge([.top, .bottom])
        .environment(\.defaultMinListRowHeight, 32)
        // The menu is each row's own; the list keeps the primary action.
        .contextMenu(forSelectionType: SidebarRowID.self) { _ in EmptyView() } primaryAction: { ids in
            guard ids.count == 1, let row = rows(ids).first else { return }
            actions.open(row, .current)
        }
        .onChange(of: selection) { _, ids in
            guard ids.count == 1, let row = rows(ids).first, row.target != windowStore.selected else { return }
            actions.open(row, .current)
        }
        .refreshable { await lists.refresh() }
        .onKeyPress(keys: [.delete]) { press in
            guard press.modifiers == .command else { return .ignored }
            let targets = rows(selection).filter(\.listed.conversation.canDelete)
            guard let browser = targets.first?.browser, targets.allSatisfy({ $0.browser === browser }) else { return .ignored }
            browser.deleting = targets.map(\.listed); return .handled
        }
        .onKeyPress(.return) {
            guard selection.count == 1, let row = rows(selection).first, row.listed.conversation.canRename else { return .ignored }
            row.browser.renaming = row.listed; return .handled
        }
    }

    private func noticeRow(_ notice: SidebarNotice) -> some View {
        HStack(spacing: 8) {
            if notice.loading {
                ProgressView().controlSize(.mini)
            } else if notice.failed {
                Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange).imageScale(.small)
            }
            VStack(alignment: .leading, spacing: 4) {
                if let action = notice.action {
                    Button(notice.title) { lists.perform(action) }.buttonStyle(.borderless)
                } else {
                    Text(notice.title)
                }
                if let detail = notice.detail {
                    Text(detail).foregroundStyle(.secondary)
                }
            }
        }
        .font(.caption)
        .selectionDisabled()
    }

    private func rowMenu(_ ids: Set<SidebarRowID>) -> some View {
        // The list redraws whenever any device's list moves; an open menu
        // is rebuilt only when what it acts on changed.
        RowMenu(rows: rows(ids), actions: actions).equatable()
    }

    private func groupHeader(_ section: ListSection) -> some View {
        GroupHeader(section: section, lists: lists, actions: actions)
    }

    private func rows(_ ids: Set<SidebarRowID>) -> [DeviceRow] {
        let sections = lists.sections
        return ids.compactMap { id in
            guard let section = sections.first(where: { $0.browser.peer == id.peer && $0.group.key == id.group }),
                  let listed = section.projectedRows.first(where: { $0.conversation.id == id.conversation }) else { return nil }
            return DeviceRow(browser: section.browser, listed: listed)
        }
    }

    private func syncSelection() {
        guard selection.count <= 1 else { return }
        guard let target = windowStore.selected, let id = target.conversation,
              let row = lists.listSections.lazy.flatMap(\.rows).first(where: { $0.id.peer == target.peer && $0.id.conversation == id })?.id else {
            if !selection.isEmpty { selection = [] }
            return
        }
        if selection != [row] { selection = [row] }
    }
}

struct ListOptionsMenu: View {
    @ObservedObject var lists: DeviceLists
    var body: some View {
        let single = lists.visible.count == 1 ? lists.visible.first : nil
        ListOptionsMenuContent(
            state: .init(preferences: lists.visible.first?.preferences, hasFilters: lists.hasFilters, showsArchived: lists.showsArchived,
                         runtimes: single.map { browser in browser.runtimes.map { .init(id: $0.id, name: browser.runtimeName($0.id)) } },
                         projects: single.map { browser in browser.projects.map { .init(id: $0.path, name: browser.projectName($0.path)) } }),
            lists: lists
        )
        // The lists republish whenever a device's list or activity moves; an
        // open menu rebuilt with them lost its scroll position and hover.
        .equatable()
    }
}

private struct ListOptionsMenuContent: View, Equatable {
    struct Choice: Equatable { let id: String; let name: String }
    struct Shown: Equatable {
        let preferences: ConversationBrowserPreferences?
        let hasFilters: Bool
        let showsArchived: Bool
        /// One device's own filters, shown when the list shows one device.
        let runtimes: [Choice]?
        let projects: [Choice]?
    }
    let state: Shown
    let lists: DeviceLists
    static func == (lhs: Self, rhs: Self) -> Bool { lhs.state == rhs.state && lhs.lists === rhs.lists }

    var body: some View {
        Menu {
            if let preferences = state.preferences {
                Picker(L10n.text("分组"), selection: binding(\.grouping, preferences.grouping)) {
                    Text(L10n.text("不分组")).tag(ConversationBrowserGrouping.none)
                    Text(L10n.text("按项目")).tag(ConversationBrowserGrouping.project)
                    Text(L10n.text("按代理")).tag(ConversationBrowserGrouping.runtime)
                    Text(L10n.text("状态")).tag(ConversationBrowserGrouping.status)
                }
                .pickerStyle(.menu)
                if preferences.grouping == .runtime || preferences.grouping == .project {
                    Picker(L10n.text("组排序"), selection: binding(\.groupSort, preferences.groupSort)) {
                        Text(L10n.text("创建时间")).tag(ConversationGroupSort.activity)
                        Text(L10n.text("手动")).tag(ConversationGroupSort.manual)
                    }
                    .pickerStyle(.menu)
                }
                Divider()
                Picker(L10n.text("发起者"), selection: Binding(
                    get: { preferences.initiator ?? .human },
                    set: { choice in lists.update { $0.initiator = choice == .human ? nil : choice } }
                )) {
                    Text(L10n.text("我发起的")).tag(ConversationInitiatorFilter.human)
                    Text(L10n.text("全部")).tag(ConversationInitiatorFilter.all)
                    Text(L10n.text("代理发起的")).tag(ConversationInitiatorFilter.agent)
                    Text(L10n.text("自动化")).tag(ConversationInitiatorFilter.automation)
                }
                .pickerStyle(.menu)
                if let runtimes = state.runtimes {
                    Picker(L10n.text("代理"), selection: binding(\.runtimeId, preferences.runtimeId)) {
                        Text(L10n.text("所有代理")).tag(String?.none)
                        ForEach(runtimes, id: \.id) { Text($0.name).tag(Optional($0.id)) }
                    }
                    .pickerStyle(.menu)
                }
                if let projects = state.projects {
                    Picker(L10n.text("项目"), selection: binding(\.project, preferences.project)) {
                        Text(L10n.text("所有项目")).tag(ConversationBrowserProject.all)
                        Text(L10n.text("无项目")).tag(ConversationBrowserProject.unspecified)
                        ForEach(projects, id: \.id) { project in
                            Text(project.name).tag(ConversationBrowserProject.path(path: project.id))
                        }
                    }
                    .pickerStyle(.menu)
                }
                if state.hasFilters {
                    Button(L10n.text("清除筛选")) { lists.clearFilters() }
                }
                Divider()
            }
            Toggle(L10n.text("显示已归档会话"), isOn: Binding(get: { state.showsArchived }, set: { lists.setShowsArchived($0) }))
            Button(L10n.text("刷新"), systemImage: "arrow.clockwise") { Task { await lists.refresh() } }
        } label: {
            Image(systemName: state.hasFilters ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease")
                .frame(width: 32, height: 32)
        }
        .menuStyle(.button).buttonStyle(.borderless)
        .accessibilityLabel(L10n.text("会话列表选项")).help(L10n.text("会话分组、筛选、排序与已归档会话"))
    }
    private func binding<Value>(_ path: WritableKeyPath<ConversationBrowserPreferences, Value>, _ current: Value) -> Binding<Value> {
        Binding(get: { state.preferences?[keyPath: path] ?? current }, set: { value in lists.update { $0[keyPath: path] = value } })
    }
}

/// A group's header: its name, the device among several, what a folded group
/// holds that needs attention, and its count. Pointer hover offers New
/// Conversation in the group, and Mark All Read on the review group, as on the Mac.
private struct GroupHeader: View {
    let section: ListSection
    @ObservedObject var lists: DeviceLists
    let actions: SidebarActions
    @State private var hovered = false

    private var canCreate: Bool { !section.merged && !section.browser.showsArchived && section.browser.canCreate }
    private var reviewUnread: Bool { section.key == .status(status: .review) && section.rows.contains { $0.row.listed.unread } }

    var body: some View {
        let showsCreate = hovered && canCreate
        let count = lists.searching ? section.rows.count : Int(section.total)
        // The chevron sits in the rows' status column, so the group's name
        // lines up with its conversations' titles, as on the Mac.
        HStack(spacing: SidebarLayout.titleSpacing) {
            Image(systemName: section.collapsed ? "chevron.right" : "chevron.down")
                .font(.caption2.weight(.bold)).foregroundStyle(.tertiary)
                .frame(width: SidebarLayout.statusWidth)
                .opacity(lists.searching ? 0 : 1)
                .accessibilityHidden(true)
            Text(section.title).lineLimit(1).layoutPriority(1)
            if section.deviceLabel != nil {
                DeviceNameText(windowStore: lists.windowStore, peer: section.browser.peer).font(.caption).foregroundStyle(.tertiary)
            }
            Spacer(minLength: 4)
            if section.collapsed {
                let signals = section.signals
                ForEach(GroupSignal.allCases.filter(signals.contains), id: \.self) { signal in
                    signal.icon.help(signal.label).accessibilityLabel(signal.label)
                }
            }
            if hovered && reviewUnread {
                HeaderButton(symbol: "envelope.open", label: L10n.text("全部已读")) { lists.markAllRead(section) }
            }
            ZStack(alignment: .trailing) {
                if count > 0 {
                    Text(count.formatted()).monospacedDigit().foregroundStyle(.tertiary).opacity(showsCreate ? 0 : 1)
                        .accessibilityLabel(L10n.text("{value} 个会话", count))
                }
                if showsCreate {
                    HeaderButton(symbol: "plus", label: L10n.text("在「{value}」中新建会话", section.title)) { actions.newConversation(section.key, section.browser.peer) }
                }
            }
            .frame(minWidth: canCreate ? 24 : 0, alignment: .trailing)
        }
        .frame(minHeight: 24)
        .font(.subheadline.weight(.semibold)).foregroundStyle(.secondary).textCase(nil)
        .listRowInsets(SidebarLayout.insets(dense: true))
        .contentShape(Rectangle())
        .onTapGesture(perform: toggle)
        .onHover { hovered = $0 }
        .contextMenu { menu }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .accessibilityAction(named: section.collapsed ? L10n.text("展开") : L10n.text("收起"), toggle)
    }

    private func toggle() {
        guard !lists.searching else { return }
        withAnimation(.easeOut(duration: 0.2)) { lists.setCollapsed(section, !section.collapsed) }
    }

    @ViewBuilder private var menu: some View {
        if canCreate {
            Button(L10n.text("新建会话"), systemImage: "square.and.pencil") { actions.newConversation(section.key, section.browser.peer) }
        }
        if reviewUnread {
            Button(L10n.text("全部已读"), systemImage: "envelope.open") { lists.markAllRead(section) }
        }
        if !section.merged, let source = section.sources.first {
            let browser = source.browser, key = source.group.key
            let shown = lists.orderableGroups(on: browser)
            if !lists.searching, shown.count > 1, let index = shown.firstIndex(of: key) {
                Divider()
                Button(L10n.text("上移")) { browser.moveGroup(key, before: shown[index - 1], shown: shown) }.disabled(index == 0)
                Button(L10n.text("下移")) { browser.moveGroup(key, before: shown.dropFirst(index + 2).first, shown: shown) }.disabled(index >= shown.count - 1)
            }
            if let path = key.projectPath ?? nil {
                Divider()
                Button(L10n.text("拷贝路径"), systemImage: "doc.on.doc") { UIPasteboard.general.string = path }
            }
        }
    }
}

private struct HeaderButton: View {
    let symbol: String
    let label: String
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            Image(systemName: symbol).imageScale(.small).frame(width: 24, height: 22).contentShape(Rectangle())
        }
        .buttonStyle(.borderless).quietHover()
        .accessibilityLabel(label).help(label)
    }
}

/// Title and state only: unread, failed, running or waiting. A fork sits under
/// the conversation it came from; under status grouping a second line names
/// its project and device. Pointer hover offers Mark Read and Archive, and a
/// swipe offers the same on touch.
struct ConversationListRow: View {
    let listed: ListedConversation
    @ObservedObject var browser: ConversationBrowserModel
    var subtitle: String? = nil
    var fork: ForkNode? = nil
    var toggleFork: (() -> Void)? = nil
    @State private var hovered = false

    var body: some View {
        let id = listed.conversation.id
        let activity = browser.activity(id, status: listed.status)
        let waiting = activity.indicator == .waiting
        let managing = browser.isManaging(id)
        let unread = activity.unread
        let canArchive = !listed.archived && browser.canArchive(listed.conversation)
        let title = listed.conversation.title.localizedText
        HStack(spacing: SidebarLayout.titleSpacing) {
            ZStack(alignment: .topTrailing) {
                Group {
                    if managing {
                        Image(systemName: "arrow.triangle.2.circlepath").foregroundStyle(.secondary).imageScale(.small)
                    } else if waiting {
                        Image(systemName: "hand.raised.fill").foregroundStyle(.orange).imageScale(.small)
                    } else if activity.indicator == .running {
                        ProgressView().controlSize(.mini)
                    } else if let label = activity.indicator.label {
                        Image(systemName: "terminal").foregroundStyle(.secondary).imageScale(.small).help(label)
                    } else if unread && listed.failed {
                        Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.red).imageScale(.small)
                    } else if unread {
                        Circle().fill(.tint).frame(width: 7, height: 7)
                    } else if listed.pinned && !browser.searching && !hovered {
                        Image(systemName: "pin.fill").foregroundStyle(.tertiary).imageScale(.small)
                    } else {
                        Color.clear
                    }
                }.frame(width: SidebarLayout.statusWidth, height: 22)
                if unread && (managing || activity.indicator != .none) {
                    Circle().fill(listed.failed ? Color.red : Color.accentColor)
                        .frame(width: 6, height: 6)
                        .padding(1)
                        .background(Color(uiColor: .systemBackground), in: Circle())
                        .padding(.top, 1)
                }
            }.accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.subheadline).fontWeight(unread ? .semibold : .regular).lineLimit(1)
                    // Keep a numbered copy's " (2)" in view.
                    .truncationMode(title.range(of: #" \([0-9]+\)$"#, options: .regularExpression) != nil ? .middle : .tail)
                if let subtitle {
                    Text(subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                }
            }
            Spacer(minLength: 0)
            if let fork, fork.hasChildren, let toggleFork {
                if fork.hiddenDescendants > 0 {
                    Text("+\(fork.hiddenDescendants)").font(.caption2).monospacedDigit().foregroundStyle(.secondary)
                        .accessibilityLabel(L10n.text("已折叠 {value} 个分支会话", fork.hiddenDescendants))
                }
                RowButton(symbol: fork.expanded ? "chevron.down" : "chevron.right", label: fork.expanded ? L10n.text("折叠分支") : L10n.text("展开分支"),
                          help: fork.autoExpanded ? L10n.text("分支中有等待处理、运行中或未读的会话") : nil, action: toggleFork)
                    .disabled(fork.autoExpanded)
            }
            if hovered && !managing {
                if listed.status == .unread { RowButton(symbol: "envelope.open", label: L10n.text("标为已读")) { browser.organize([listed], .markRead) } }
                if canArchive { RowButton(symbol: "archivebox", label: L10n.text("归档")) { browser.organize([listed], .archive) } }
            }

        }
        .padding(.leading, ForkConnectors.indent(fork?.depth ?? 0))
        .overlay(alignment: .leading) {
            if let fork, fork.depth > 0 { ForkConnectors(node: fork).allowsHitTesting(false).accessibilityHidden(true) }
        }
        .contentShape(Rectangle())
        .onHover { hovered = $0 }
        // Denser than the default sidebar row, closer to the Mac list.
        .listRowInsets(SidebarLayout.insets(dense: subtitle != nil))
        .swipeActions(edge: .leading) {
            if !listed.archived {
                if listed.unread {
                    Button(L10n.text("标为已读"), systemImage: "envelope.open") { browser.organize([listed], .markRead) }.tint(.blue)
                } else {
                    Button(L10n.text("标为未读"), systemImage: "envelope.badge") { browser.organize([listed], .markUnread) }.tint(.blue)
                }
            }
        }
        .swipeActions(edge: .trailing) {
            if canArchive {
                Button(L10n.text("归档"), systemImage: "archivebox") { browser.organize([listed], .archive) }.tint(.indigo)
            }
            if !listed.archived {
                Button(listed.pinned ? L10n.text("取消置顶") : L10n.text("置顶"), systemImage: listed.pinned ? "pin.slash" : "pin") {
                    browser.organize([listed], listed.pinned ? .unpin : .pin)
                }.tint(.orange)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityActions {
            if let fork, fork.hasChildren, !fork.autoExpanded, let toggleFork {
                Button(fork.expanded ? L10n.text("折叠分支") : L10n.text("展开分支"), action: toggleFork)
            }
        }
        .accessibilityValue([subtitle, unread ? (listed.failed ? L10n.text("未读，上一轮失败") : L10n.text("未读")) : nil, activity.indicator.label,
                             fork.flatMap { $0.hiddenDescendants > 0 ? L10n.text("已折叠 {value} 个分支会话", $0.hiddenDescendants) : nil }]
            .compactMap { $0 }.joined(separator: L10n.text("，")))
    }
}

private struct RowButton: View {
    let symbol: String
    let label: String
    var help: String? = nil
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            Image(systemName: symbol).imageScale(.small).frame(width: 22, height: 20).contentShape(Rectangle())
        }
        .buttonStyle(.borderless).quietHover()
        .accessibilityLabel(label).help(help ?? label)
    }
}

/// The same conversation actions in the list and on tabs.
struct ConversationManagementMenu: View {
    @ObservedObject var browser: ConversationBrowserModel
    let rows: [ListedConversation]
    let actions: SidebarActions

    var body: some View {
        let stoppable = rows.compactMap { row in
            browser.stoppableActivity(row.conversation.id).map { (row, $0) }
        }
        if !stoppable.isEmpty {
            Button(rows.count > 1 ? L10n.text("停止所选会话") : L10n.text("停止"), systemImage: "stop.circle") {
                for (row, activity) in stoppable { browser.stop(row, observed: activity) }
            }
            Divider()
        }
        if rows.count == 1, let row = rows.first {
            Button(L10n.text("重命名…"), systemImage: "pencil") { browser.renaming = row }.disabled(!row.conversation.canRename)
        }
        if !rows.isEmpty {
            // The Mac's items in its order; on a lifted menu the frequent
            // three sit in one row, so the menu fits without scrolling.
            ControlGroup {
                if !rows.contains(where: \.archived) {
                    if rows.allSatisfy(\.pinned) { Button(L10n.text("取消置顶"), systemImage: "pin.slash") { browser.organize(rows, .unpin) } }
                    else { Button(L10n.text("置顶"), systemImage: "pin") { browser.organize(rows, .pin) } }
                }
                if rows.contains(where: \.unread) { Button(L10n.text("标为已读"), systemImage: "envelope.open") { browser.organize(rows, .markRead) } }
                else { Button(L10n.text("标为未读"), systemImage: "envelope.badge") { browser.organize(rows, .markUnread) }.disabled(rows.contains(where: \.archived)) }
                if rows.allSatisfy(\.archived) {
                    Button(L10n.text("取消归档"), systemImage: "tray.and.arrow.up") { browser.organize(rows, .unarchive) }
                } else {
                    Button(L10n.text("归档"), systemImage: "archivebox") { browser.organize(rows.filter { !$0.archived }, .archive) }
                        .disabled(rows.contains { !browser.canArchive($0.conversation) })
                }
            }
            moveMenu
        }
        if rows.count == 1, let row = rows.first {
            Divider()
            let deviceRow = DeviceRow(browser: browser, listed: row)
            ControlGroup {
                Button(L10n.text("新标签页"), systemImage: "plus.square.on.square") { actions.open(deviceRow, .newTab) }
                Button(L10n.text("右侧拆分"), systemImage: "rectangle.split.2x1") { actions.open(deviceRow, .split(.horizontal)) }
                Button(L10n.text("下方拆分"), systemImage: "rectangle.split.1x2") { actions.open(deviceRow, .split(.vertical)) }
            }
            if let newWindow = actions.openInNewWindow {
                Button(L10n.text("在新窗口中打开"), systemImage: "macwindow.badge.plus") { newWindow(deviceRow) }
            }
            Divider()
            Menu(L10n.text("拷贝")) {
                Button(L10n.text("会话 ID")) { UIPasteboard.general.string = row.nativeId }.disabled(row.nativeId.isEmpty)
                if let uri = row.agentsUri { Button("xURL") { UIPasteboard.general.string = uri } }
                if let cwd = row.conversation.cwd { Button(L10n.text("工作目录")) { UIPasteboard.general.string = cwd } }
            }
        }
        Divider()
        Button(rows.count > 1 ? L10n.text("删除所选会话…") : L10n.text("删除…"), systemImage: "trash", role: .destructive) { browser.deleting = rows }
            .disabled(rows.isEmpty || !rows.allSatisfy(\.conversation.canDelete))
    }

    private var moveMenu: some View {
        let current = Set(rows.map(\.project))
        return Menu(L10n.text("移到项目")) {
            ForEach(browser.projects.filter { current != [$0.path] }, id: \.path) { project in
                Button(browser.projectName(project.path)) { browser.organize(rows, .moveToProject(path: project.path)) }
            }
            if rows.contains(where: \.moved) {
                Divider()
                Button(L10n.text("移回工作目录所在项目")) { browser.organize(rows, .moveToProject(path: nil)) }
            }
        }
    }
}

struct ConversationManagementDialogs: ViewModifier {
    @ObservedObject var browser: ConversationBrowserModel
    let deleted: ([ListedConversation]) -> Void
    @State private var title = ""
    func body(content: Content) -> some View {
        content
            .alert(L10n.text("重命名会话"), isPresented: Binding(get: { browser.renaming != nil }, set: { if !$0 { browser.renaming = nil } })) {
                TextField(L10n.text("会话名称"), text: $title)
                Button(L10n.text("取消"), role: .cancel) { browser.renaming = nil }
                Button(L10n.text("重命名")) {
                    if let row = browser.renaming { browser.rename(row, title: title) }
                    browser.renaming = nil
                }.disabled(title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .onChange(of: browser.renaming?.conversation.id) { _, _ in title = browser.renaming?.conversation.title.localizedText ?? "" }
            .alert(browser.deleting.count == 1 ? L10n.text("删除会话？") : L10n.text("删除 {value} 个会话？", String(browser.deleting.count)),
                   isPresented: Binding(get: { !browser.deleting.isEmpty }, set: { if !$0 { browser.deleting = [] } })) {
                Button(L10n.text("取消"), role: .cancel) { browser.deleting = [] }
                Button(L10n.text("删除"), role: .destructive) {
                    deleted(browser.deleting)
                    browser.delete(browser.deleting)
                    browser.deleting = []
                }
            } message: {
                Text(L10n.text("将永久删除所选会话及其在各代理中的关联数据。此操作无法撤销。"))
            }
    }
}

/// The list's columns, shared by rows, group headers and page rows so their
/// titles line up: a status column, then the title.
enum SidebarLayout {
    static let statusWidth: CGFloat = 18
    static let titleSpacing: CGFloat = 6
    static let titleInset = statusWidth + titleSpacing
    static func insets(dense: Bool) -> EdgeInsets {
        EdgeInsets(top: dense ? 4 : 6, leading: 10, bottom: dense ? 4 : 6, trailing: 14)
    }
}

/// The rest of one device's group, as the Mac's page row: how many remain,
/// then progress while they load and a retry when they could not.
/// What a long press lifts for a conversation: its whole title, which the
/// row and the tab clip, and where it lives.
struct ConversationMenuPreview: View {
    let title: String
    var detail: [String] = []
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.headline).fixedSize(horizontal: false, vertical: true)
            if !detail.isEmpty {
                Text(detail.joined(separator: " · ")).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .padding(.horizontal, 18).padding(.vertical, 14)
        .frame(width: 360, alignment: .leading)
    }
}

private struct RowMenu: View, Equatable {
    let rows: [DeviceRow]
    let actions: SidebarActions
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.rows.map(\.listed) == rhs.rows.map(\.listed)
            && lhs.rows.map { ObjectIdentifier($0.browser) } == rhs.rows.map { ObjectIdentifier($0.browser) }
    }
    var body: some View {
        if let browser = rows.first?.browser, rows.allSatisfy({ $0.browser === browser }) {
            ConversationManagementMenu(browser: browser, rows: rows.map(\.listed), actions: actions)
        } else if !rows.isEmpty {
            Text(L10n.text("所选会话分属多台设备，请分别操作"))
        }
    }
}
#endif
