#if DEBUG
extension PreviewData {
    static func validateSidebar(_ controller: WorkspaceController, browser: ConversationBrowserModel, chats: [SideChatActivity]) {
        let tree = controller.lists.listSections.flatMap(\.rows)
        let parent = tree.first { $0.id.conversation == "sample" }!
        let branch = tree.first { $0.id.conversation == "sample-3" }
        if parent.fork?.expanded == true {
            precondition(parent.sideFork?.depth == 1 && branch?.fork?.depth == 1 && parent.sideFork?.continuesBelow == true)
        } else {
            precondition(parent.fork?.hiddenDescendants == 2 && parent.sideFork == nil && branch == nil)
        }
        let unread = tree.first { $0.id.conversation == "sample-2" }
        precondition(unread?.fork?.autoExpanded == true && unread?.sideFork?.depth == 1)
        let snapshot = SidebarSnapshot(lists: controller.lists)
        let parentID = unread!.id
        let child = SidebarRowID(peer: parentID.peer, group: parentID.group, conversation: "preview-side-1")
        precondition(snapshot.rows[child] == nil && snapshot.displays[child]?.isSideChat == true)
        precondition(snapshot.sideChat(child)?.parent.target == unread?.row.target)
        precondition(snapshot.changes(from: SidebarSnapshot()) != nil)
        precondition(SidebarSnapshot(lists: controller.lists).changes(from: snapshot) == nil)
        var updated = chats
        updated[1].firstQuestion = "另一条侧聊问题"
        browser.apply(.init(sideChats: updated, sessions: [], finished: [], cursor: 0))
        precondition(SidebarSnapshot(lists: controller.lists).changes(from: snapshot) != nil)
        browser.apply(.init(sideChats: chats, sessions: [], finished: [], cursor: 0))
        var writes = ConversationWrites()
        writes.begin(["sample", "sample-2"])
        writes.begin(["sample"])
        writes.finish(["sample", "sample-2"])
        precondition(Set(writes.ids) == ["sample"])
        writes.finish(["sample"])
        precondition(writes.ids.isEmpty)
        print("PASS iOS sidebar updates, side-chat targets and overlapping batch writes")
    }
}
#endif
