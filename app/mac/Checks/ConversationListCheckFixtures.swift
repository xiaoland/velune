#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

let longProject = ConversationGroupKey.project(path: "/synthetic/long")
let lastProject = ConversationGroupKey.project(path: "/synthetic/last")

func listCheckNote(_ message: String) {
    FileHandle.standardError.write(Data((message + "\n").utf8))
}

extension Transport {
    /// Fixture sessions carry no origin evidence, and only the "all" scope lists those.
    func showAllOriginsForCheck() throws {
        var preferences = try list().conversationBrowserPreferences
        preferences.initiator = .all
        _ = try setConversationBrowserPreferences(preferences)
        let stored = try list().conversationBrowserPreferences.initiator
        precondition(stored == .all, "all-origins preference not stored")
    }
}

func listCheckRow(_ id: String, group: ConversationGroupKey, cwd: String = "/synthetic/long",
                          fork: String? = nil, unread: Bool = false, failed: Bool = false) -> ListedConversation {
    let project: String? = if case .project(let path) = group { path } else { cwd }
    return .init(conversation: .init(id: id, title: .native(id), updatedAtUnixMs: nil, createdAtUnixMs: nil,
                                     runtimeId: "sample-instance", cwd: cwd, canRename: true, canDelete: true,
                                     parentConversationId: nil, nativeReadState: nil, forkParentId: fork, initiator: .human),
                 nativeId: id, agentsUri: nil, pinned: group == .pinned, unread: unread, archived: false,
                 project: project, status: unread ? .unread : .read, moved: false, failed: failed, group: group)
}

@MainActor func seedList(_ device: DeviceStore, _ rows: [ListedConversation],
                                 groups: [ConversationGroupKey], grouping: ConversationBrowserGrouping,
                                 collapsed: [ConversationGroupKey] = [], more: Set<ConversationGroupKey> = [],
                                 failures: [HistoryFailure] = [], listFailures: [ConversationListFailure] = [], runtimes: [RuntimeInstance]? = nil) {
    let descriptors = groups.enumerated().map { index, key in
        let count = UInt32(rows.filter { $0.group == key }.count)
        let folded = collapsed.contains(key)
        // Preserve the fixture's source order when the projection sorts projects by activity.
        let latest = grouping == .project ? Int64(groups.count - index) : nil
        return ConversationGroup(key: key, name: nil, total: count + (more.contains(key) ? 10 : 0), loaded: folded ? 0 : count,
                                 latestActivityUnixMs: latest, collapsed: folded)
    }
    var preferences = ConversationBrowser().preferences
    preferences.grouping = grouping
    preferences.collapsed = collapsed
    let listed = rows.filter { row in row.group.map { !collapsed.contains($0) } ?? true }
    device.applyList(.init(conversations: listed, conversationGroups: descriptors, conversationProjects: [], workingDirectoryProjects: [:],
                           showsArchived: false, historyFailures: failures, listFailures: listFailures, gateways: [], runtimeInstances: runtimes ?? device.runtimeInstances,
                           runtimeTypes: device.runtimeTypes, modelTemplates: [], conversationBrowserLimits: .init(page: 100, total: 200),
                           outlinePresentation: .popover, linkedConversationOpening: .currentTab, usageDisplay: .used,
                           contextUsageDisplay: .used, conversationBrowserPreferences: preferences, statusLine: [],
                           providerImportTypes: [], protocols: [], selectedRuntimeInstanceId: nil,
                           runtimeAvailability: defaultRuntimeAvailability(runtimes ?? device.runtimeInstances)))
    let template = device.previewSnapshots["sample-0"]!
    for value in rows {
        var snapshot = template
        snapshot.conversation = BindingMapping.listed(value)
        device.keepPreviewSnapshot(snapshot)
    }
}

@MainActor func seedShellMotionList(_ device: DeviceStore) -> String {
    let ids = (0..<60).map { String(format: "sidebar-motion-%02d", $0) }
    seedList(device, ids.map { listCheckRow($0, group: .all) }, groups: [.all], grouping: .none)
    return ids.last!
}

@MainActor func runListLoop(_ time: TimeInterval = 0.02) {
    RunLoop.main.run(until: Date().addingTimeInterval(time))
    precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive, "离屏检查必须持续禁止激活")
    precondition(NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow }, "离屏检查的窗口不得显示或取得键盘焦点")
}

@MainActor func waitForList(_ message: String, until condition: () -> Bool) {
    let deadline = Date().addingTimeInterval(3)
    while !condition() && Date() < deadline { runListLoop() }
    precondition(condition(), message)
}
@MainActor func listCheckKey(_ window: NSWindow, code: UInt16, text: String,
                             flags: NSEvent.ModifierFlags = []) -> NSEvent {
    NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
                     windowNumber: window.windowNumber, context: nil, characters: text,
                     charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
}
#endif
