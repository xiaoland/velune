import AppKit
import VeluneBindings

extension SessionListViewController {
    var focusedRow: AggregatedRowID? {
        let current = model.focused.store
        guard let id = current.selectedConversationID, !ConversationStore.isDraftConversation(id),
              let device = list.devices.first(where: { $0.store === current.device }) else { return nil }
        return list.rowID(device: device, conversationID: id)
    }

    func visibilityChanged(_ open: Bool) {
        needsReveal = open
        revealWork?.cancel()
        revealWork = nil
        if open { scheduleReveal() }
    }

    func cancelReveal() {
        needsReveal = false
        revealWork?.cancel()
        revealWork = nil
    }

    func scheduleReveal() {
        guard visible, needsReveal, revealWork == nil, let window = tableView.window,
              !WorkspaceSplitController.areasMoving(in: window) else { return }
        let work = DispatchWorkItem { [weak self, weak window] in
            guard let self else { return }
            revealWork = nil
            guard let window, visible, tableView.window === window,
                  !WorkspaceSplitController.areasMoving(in: window),
                  !tableView.visibleRect.isEmpty, tableView.numberOfRows > 0 else { return }
            needsReveal = false
            if let target = revealTarget() { reveal(target) }
        }
        revealWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(32), execute: work)
    }

    func revealTarget() -> ConversationListItemID? {
        guard model.hasConversationFocus else { return nil }
        let current = model.focused.store
        guard let id = current.selectedConversationID, !ConversationStore.isDraftConversation(id),
              let device = list.devices.first(where: { $0.store === current.device }) else { return nil }
        if let row = focusedRow, let section = snapshot.sections.first(where: {
            $0.contentRows?.contains(where: { $0.id == row }) ?? ($0.id == row.section)
        }) {
            if !list.isExpanded(section, browser: model.listBrowser) { return .header(section.id) }
            if snapshot.rowIndex[.row(row)] != nil { return .row(row) }
            let parents = Dictionary(section.conversations.compactMap { conversation in
                conversation.forkParentID.map { (conversation.id, $0) }
            }, uniquingKeysWith: { first, _ in first })
            var visited: Set<String> = [id]
            var child = id
            while let parent = parents[child], visited.insert(parent).inserted {
                let ancestor = ConversationListItemID.row(.init(section: section.id, conversation: parent))
                if snapshot.rowIndex[ancestor] != nil { return ancestor }
                child = parent
            }
        } else if list.searchText.isEmpty, let remembered = current.rememberedListEntry(id: id),
                  let key = LoadedConversationWindow(rows: [remembered.projectionFacts()]).project(pages: [],
                      preferences: list.scopedPreferences(for: device) ?? model.listBrowser.preferences,
                      archived: list.archived, search: .none, deviceInScope: list.visibleDevices.contains { $0.id == device.id }).first?.group.key,
                  let section = snapshot.sections.first(where: {
                      $0.device.id == device.id && $0.key == key
                          && $0.group.collapsed && list.showsHeader($0)
                  }), !list.isExpanded(section, browser: model.listBrowser) {
            return .header(section.id)
        }
        return nil
    }

    @discardableResult func reveal(_ target: ConversationListItemID) -> Bool {
        guard let index = snapshot.rowIndex[target], index < tableView.numberOfRows else { return false }
        let row = tableView.rect(ofRow: index)
        let viewport = tableView.visibleRect
        guard !viewport.isEmpty, !viewport.contains(row) else { return false }
        guard let window = tableView.window else { return false }
        let clip = scrollView.contentView
        let rowInClip = tableView.convert(row, to: clip)
        let bounds = clip.bounds
        let document = clip.documentRect
        func constrain(_ point: NSPoint) -> NSPoint {
            clip.constrainBoundsRect(NSRect(origin: point, size: bounds.size)).origin
        }
        let minimum = constrain(NSPoint(x: document.minX - bounds.width, y: document.minY - bounds.height))
        let maximum = constrain(NSPoint(x: document.maxX, y: document.maxY))
        let desired = constrain(NSPoint(x: bounds.minX, y: rowInClip.midY - bounds.height / 2))
        let scale = window.backingScaleFactor
        func align(_ value: CGFloat, min lower: CGFloat, max upper: CGFloat) -> CGFloat {
            let first = ceil(lower * scale), last = floor(upper * scale)
            let nearest = (value * scale).rounded()
            return (first <= last ? min(max(nearest, first), last) : nearest) / scale
        }
        let origin = NSPoint(x: align(desired.x, min: minimum.x, max: maximum.x),
                             y: align(desired.y, min: minimum.y, max: maximum.y))
        guard origin != clip.bounds.origin else { return false }
        #if VELUNE_DEV_CHECKS
        ShellMotionUpdates.note(.nativeScroll)
        #endif
        clip.scroll(to: origin)
        scrollView.reflectScrolledClipView(clip)
        return true
    }
}
