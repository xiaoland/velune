#if DEBUG
import UIKit
import Combine

extension PreviewData {
    static func validateWindow(_ draft: ConversationModel) {
        let route = WindowRoute(peer: "preview", target: draft.target)
        let suite = "app.velune.preview." + route.id
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let key = "workspace." + route.id
        let encoder = JSONEncoder()
        var savedDraft = draft.target
        savedDraft.title = "old locale"
        let selected = try! JSONSerialization.jsonObject(with: encoder.encode(savedDraft))
        let savedComposer = try! JSONSerialization.jsonObject(with: encoder.encode(draft.composerState))
        let record = try! JSONSerialization.data(withJSONObject: [
            "peer": "preview",
            "selected": selected,
            "composers": ["preview/new-conversation": savedComposer],
            "drafts": [:],
        ])
        defaults.set(record, forKey: key)
        let window = WindowStore(route: route, directory: DeviceDirectory(), defaults: defaults)
        assert(window.selected?.title == L10n.text("新会话"))
        assert(window.currentModel?.composer.draft == draft.composer.draft && defaults.data(forKey: key) == record,
               "Opening a saved window must not rewrite its draft record")
        var unknown = try! JSONSerialization.jsonObject(with: record) as! [String: Any]
        var unknownComposer = savedComposer as! [String: Any]
        unknownComposer["composerSchema"] = 999
        unknown["composers"] = ["preview/new-conversation": unknownComposer]
        let unknownRecord = try! JSONSerialization.data(withJSONObject: unknown)
        defaults.set(unknownRecord, forKey: key)
        let transientWindow = WindowStore(route: route, directory: DeviceDirectory(), defaults: defaults)
        assert(transientWindow.selected == draft.target && transientWindow.currentModel?.composer.draft.isEmpty == true)
        transientWindow.persist()
        assert(defaults.data(forKey: "workspace.unreadable." + route.id) == unknownRecord, "An unreadable restore point must be kept aside")
        assert((try? WindowRecord.decode(defaults.object(forKey: key)!)) != nil, "A window must keep saving after an unreadable restore point")
        var retired = try! JSONSerialization.jsonObject(with: record) as! [String: Any]
        var retiredComposer = savedComposer as! [String: Any]
        retiredComposer["retiredField"] = true
        retired["composers"] = ["preview/new-conversation": retiredComposer]
        retired["listIntent"] = ["peers": "unreadable"]
        defaults.set(try! JSONSerialization.data(withJSONObject: retired), forKey: key)
        let updated = WindowStore(route: route, directory: DeviceDirectory(), defaults: defaults)
        assert(updated.currentModel?.composer.draft == draft.composer.draft, "A retired field or unreadable list view must not cost the window its drafts")
        if let problem = ProblemStore.shared.items.first(where: { $0.source == "恢复窗口" && $0.context == route.id }) {
            ProblemStore.shared.clear(problem.id)
        }
        let json = { (layout: WorkspaceLayout) in try! JSONSerialization.jsonObject(with: encoder.encode(layout)) }
        let multi = try! JSONSerialization.data(withJSONObject: [
            "peer": "device-a", "composers": [:], "drafts": [:],
            "layouts": ["device-a": json(WorkspaceLayout(showing: ConversationTarget(rows[1], peer: ""))),
                        "device-b": json(WorkspaceLayout(showing: ConversationTarget(rows[2], peer: "")))],
        ])
        defaults.set(multi, forKey: key)
        let migrated = WindowStore(route: route, directory: DeviceDirectory(), defaults: defaults)
        assert(migrated.filter == nil && migrated.selected?.peer == "device-a" && migrated.selected?.conversation == rows[1].conversation.id
               && migrated.layout.closed.contains { $0.peer == "device-b" && $0.conversation == rows[2].conversation.id },
               "A one-device window must keep its tabs on that device and the others' as closed tabs")
        let legacy = try! JSONSerialization.data(withJSONObject: [
            "workspace": ["groups": [rows[1], rows[2]].flatMap { row in
                              (json(WorkspaceLayout(showing: ConversationTarget(row, peer: "preview"))) as! [String: Any])["groups"] as! [Any]
                          }, "axis": "vertical", "closed": []] as [String: Any],
            "composers": [:], "drafts": [:],
        ])
        defaults.set(legacy, forKey: key)
        let grid = WindowStore(route: route, directory: DeviceDirectory(), defaults: defaults)
        guard case .split(let column) = grid.layout.grid, column.axis == .vertical, column.children.count == 2 else { fatalError("A saved column must become a vertical split") }
        assert(grid.layout.tools == ToolWindowLayout() && defaults.data(forKey: key) == legacy,
               "Opening an older grid must leave its record intact and start with the default tools")
        let lower = grid.layout.groups[1]
        grid.focus(group: lower.id)
        grid.open(ConversationTarget(rows[3], peer: "preview"), .newTab)
        let moved = grid.layout.groups[1].tabs.last!.id
        grid.drop(tab: moved, on: lower.id, zone: .edge(.trailing))
        guard case .split(let outer) = grid.layout.grid, outer.axis == .vertical, case .split(let inner) = outer.children[1], inner.axis == .horizontal else {
            fatalError("A tab dropped on a lower group's right edge must split that group alone")
        }
        let before = grid.layout
        grid.drop(tab: moved, on: grid.layout.groups[2].id, zone: .edge(.leading))
        assert(grid.layout.grid == before.grid, "A group's only tab beside itself has nowhere new to go")
        grid.drop(tab: moved, on: grid.layout.groups[0].id, zone: .center)
        assert(grid.layout.groups.count == 2 && grid.layout.groups[0].tabs.contains { $0.id == moved }, "Moving a group's last tab away closes that group")
        grid.mutate {
            $0.tools.move(.composer, to: .docked(.bottom))
            $0.tools.move(.agents, to: .docked(.bottom))
            $0.tools[.agents].weight = 0.7
            $0.tools.bottomHeight = 264
            $0.tools.toggleArea(.bottom)
        }
        assert(!grid.layout.tools.isOpen(.composer) && grid.layout.tools[.composer].place == .docked(.bottom))
        grid.mutate { $0.tools.toggleEditorOnly() }
        let saved = try! JSONDecoder().decode(WorkspaceLayout.self, from: JSONEncoder().encode(grid.layout))
        assert(saved == grid.layout, "The grid must survive saving")
        let savedRecord = try! JSONSerialization.jsonObject(with: defaults.data(forKey: key)!) as! [String: Any]
        assert((savedRecord["workspace"] as? [String: Any])?["grid"] != nil, "A saved window must keep its grid")
        let restoredGrid = WindowStore(route: route, directory: DeviceDirectory(), defaults: defaults)
        assert(restoredGrid.layout == grid.layout, "Reopening the window must restore its grid and tool arrangement")
        restoredGrid.mutate { $0.tools.toggleEditorOnly() }
        assert(restoredGrid.layout.tools.isOpen(.left) && !restoredGrid.layout.tools.isOpen(.bottom))
        restoredGrid.mutate { $0.tools.toggleArea(.bottom) }
        assert(restoredGrid.layout.tools.tools(in: .bottom) == [.composer, .agents])
        validateNamedWindows(defaults: defaults)
        validateWindowReview(defaults: defaults, draft: draft)
        let first = ConversationTarget(rows[1], peer: "preview")
        let second = ConversationTarget(rows[2], peer: "preview")
        let navigationRoute = WindowRoute(peer: "preview", target: first)
        let navigation = WindowStore(route: navigationRoute, directory: DeviceDirectory(), defaults: defaults)
        guard let originalTab = navigation.focusedTab?.id else { fatalError("The window must show the route's target") }
        navigation.currentModel?.readingOffset = 240
        navigation.open(second)
        navigation.open(second, .newTab)
        assert(navigation.focusedTab?.id == originalTab && navigation.focusedGroup.tabs.count == 1,
               "Opening the shown conversation again must select its existing tab")
        navigation.back()
        assert(navigation.selected == first && navigation.canGoForward && !navigation.canGoBack,
               "Going back must restore the previous target without adding duplicate history")
        let restoredNavigation = WindowStore(route: navigationRoute, directory: DeviceDirectory(), defaults: defaults)
        assert(restoredNavigation.currentModel?.readingOffset == 240,
               "Changing tabs must save the previous conversation's reading position")
        restoredNavigation.forward()
        assert(restoredNavigation.selected == second && restoredNavigation.canGoBack,
               "The tab's forward history must survive restoring the window")
        restoredNavigation.close(tab: originalTab)
        restoredNavigation.reopenClosedTab()
        assert(restoredNavigation.selected == second && !restoredNavigation.canReopenClosedTab,
               "Reopening must restore the last closed target and consume the closed entry")
        let reopened = WindowStore(route: navigationRoute, directory: DeviceDirectory(), defaults: defaults)
        assert(reopened.selected == second && !reopened.canReopenClosedTab,
               "Reopening a tab must persist the tab and the consumed entry together")

        let source = WindowStore(route: WindowRoute(peer: "preview", target: first), directory: DeviceDirectory(), defaults: defaults)
        let moving = source.focusedTab!.id
        source.currentModel!.restore(ComposerState(text: "keep in source", offset: 340))
        source.open(second)
        source.currentModel!.restore(ComposerState(text: "carry to destination"))
        source.open(first, .newTab)
        let move = source.routeForMovingTab(moving)!
        assert(source.existingModel(second) != nil, "Requesting a scene must not detach its tab")
        let destination = WindowStore(route: move, directory: source.directory, defaults: defaults)
        assert(destination.currentModel?.composer.draft == "carry to destination")
        assert(source.existingModel(second) == nil && source.currentModel?.composer.draft == "keep in source")
        destination.back()
        assert(destination.selected == first && destination.currentModel?.readingOffset == 340)
        assert(destination.currentModel?.composer.draft.isEmpty == true, "Shared history must not duplicate editable input")
        var alternative = draft.target
        alternative.runtime = "another-runtime"
        assert(destination.model(for: draft.target) === destination.model(for: alternative))
        alternative.peer = "another-device"
        assert(destination.model(for: draft.target) !== destination.model(for: alternative))
        validateCommands(in: destination, next: second)
        if UIDevice.current.userInterfaceIdiom == .pad { validateDockHeaders(in: destination) }
        print("PASS iOS tab handoff, shared history and per-peer draft identity")
    }

    private static func validateNamedWindows(defaults: UserDefaults) {
        let directory = DeviceDirectory()
        let route = WindowRoute()
        let a = WindowStore(route: route, directory: directory, defaults: defaults)
        let b = WindowStore(route: WindowRoute(), directory: directory, defaults: defaults)
        a.filter = "synthetic-a"
        b.filter = "synthetic-b"
        a.mutate {
            $0.tools.move(.outline, to: .docked(.right))
            $0.tools.toggleArea(.right)
            $0.tools.rightWidth = 390
        }
        a.updateInterface { $0.sidebarVisible = false }
        a.saveWindow(named: "Synthetic A", asCopy: false)
        let original = a.namedWindow!.id
        a.saveWindow(named: "Synthetic B", asCopy: true)
        let copy = a.namedWindow!.id
        a.mutate { $0.tools.toggleArea(.right) }
        a.saveWindow(named: "Synthetic C", asCopy: false)
        assert(a.namedWindow?.id == copy && b.filter == "synthetic-b")
        assert(b.layout.tools == ToolWindowLayout())
        a.discardIntent()
        let restored = WindowStore(route: WindowRoute(namedWindow: original), directory: directory, defaults: defaults)
        let restoredCopy = WindowStore(route: WindowRoute(namedWindow: copy), directory: directory, defaults: defaults)
        assert(!restored.interface.sidebarVisible && restored.filter == "synthetic-a" && !restored.layout.tools.isOpen(.right))
        assert(restored.layout.tools.width(in: .right) == 390)
        assert(restoredCopy.namedWindow?.name == "Synthetic C" && restoredCopy.layout.tools.isOpen(.right))
        restoredCopy.deleteNamed(copy)
        assert(restoredCopy.namedWindow == nil && !restoredCopy.namedWindows.contains { $0.id == copy })
        let next = WindowStore(route: route, directory: directory, defaults: defaults)
        assert(next.layout.tools == ToolWindowLayout() && next.filter == "synthetic-b")
        let legacy = WindowRoute()
        defaults.set(try! JSONEncoder().encode(WindowRecord(peer: "synthetic-a", workspace: WorkspaceLayout())),
                     forKey: "workspace." + legacy.id)
        assert(WindowStore(route: legacy, directory: directory, defaults: defaults).filter == "synthetic-a")
        let older = WindowRoute()
        defaults.set(try! JSONEncoder().encode(WindowRecord(peer: "synthetic-a")), forKey: "workspace." + older.id)
        assert(WindowStore(route: older, directory: directory, defaults: defaults).filter == nil)
    }

    private static func validateWindowReview(defaults: UserDefaults, draft: ConversationModel) {
        let directory = DeviceDirectory()
        let a = WindowStore(route: WindowRoute(), directory: directory, defaults: defaults)
        let b = WindowStore(route: WindowRoute(), directory: directory, defaults: defaults)
        let peer = "preview"
        let base = ConversationBrowserPreferences(grouping: .runtime, runtimeId: nil, project: .all, groupSort: .activity)
        var grouped = base, reversed = base
        grouped.grouping = .project
        reversed.attentionFirst = true
        let initial = BrowserIntent(preferences: base, archived: false)
        a.setBrowserIntent(from: initial, to: BrowserIntent(preferences: grouped, archived: false), peer: peer)
        b.setBrowserIntent(from: initial, to: BrowserIntent(preferences: reversed, archived: false), peer: peer)
        let c = WindowStore(route: WindowRoute(), directory: directory, defaults: defaults)
        assert(a.listIntent.peers[peer]?.preferences == grouped && b.listIntent.peers[peer]?.preferences == reversed
               && c.listIntent.peers[peer]?.preferences?.grouping == .project
               && c.listIntent.peers[peer]?.preferences?.attentionFirst == true, "review #8 recent list fields")

        let model = ConversationModel(client: draft.client, target: draft.target)
        let composer = model.composer
        let runtime = composer.runtimeID
        let permission = PermissionMode(id: "review-inherited", label: "Review inherited", detail: "")
        let other = PermissionMode(id: "review-explicit", label: "Review explicit", detail: "")
        let owner = "review-owner"
        let context = ComposerContextKey.newConversation
        let target = ComposerTarget(context: context, revision: 0,
            choices: ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false))
        let request = ComposerTargetRequest(runtimeId: runtime, conversationId: nil)
        let basis = NextTurnInput(runtimeId: runtime, runtimeType: nil, providers: [], catalog: nil,
            permissionOptions: .known(modes: [permission, other]), newConversation: .lastChosen)
        composer.seedExecution(WindowExecutionChoice(peer: peer, destination: composer.destination,
                                                     choice: TurnChoice(permissionMode: permission.id), kind: nil))
        composer.installPreviewTarget(PreparedComposerTarget(request: request, ownerId: owner, context: context,
            target: target, defaultRuntimeId: runtime, basis: basis))
        let workspace = WorkspaceController(windowStore: c)
        func items() -> [PaletteItem] { ExecutionMenu.choices(.permission, model: model, workspace: workspace) }
        func agrees(_ selected: String?) -> Bool {
            let checked = items().first(where: \.checked)?.id
            return checked == selected.map { "permission:" + $0 }
                && items().contains { $0.id == "default:permission" } == (selected != nil)
                && composer.submissionChoice(for: runtime)?.permissionMode == selected
        }
        assert(agrees(permission.id), "review #10 inherited permission and request")
        let revision = composer.modelSelectionRevision
        composer.chooseModel(.managed(modelRecordKey: "removed-from-review-catalog"))
        assert(composer.modelSelectionRevision == revision && agrees(permission.id),
               "a rejected model choice cannot trigger picker waiting or replace inherited execution")
        composer.choosePermission(other.id)
        assert(agrees(other.id), "review #10 explicit permission and request")
        composer.choosePermission(nil)
        assert(agrees(nil), "review #10 cleared permission and request")
    }
}
#endif
