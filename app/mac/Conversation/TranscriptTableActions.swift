import AppKit
import Combine
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

extension TranscriptTableController {
    func observeFind(_ find: TranscriptFind) {
        findChanges = Publishers.CombineLatest(find.$isShown, find.$query).sink { [weak self] shown, query in
            self?.setFindQuery(shown ? query : "")
        }
    }

    func setFindQuery(_ query: String) {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard findQuery != query else { return }
        if findQuery.isEmpty && !query.isEmpty {
            anchorBeforeFind = captureAnchor()
        }
        findQuery = query
        let needsReset = !findWork.isEmpty || !findToolGroups.isEmpty || !findBlocks.isEmpty
        clearFindDisclosure()
        if query.isEmpty {
            rebuildEntries(anchor: anchorBeforeFind)
            restore(anchorBeforeFind)
            anchorBeforeFind = nil
        } else if needsReset {
            rebuildEntries()
        }
        for (id, cell) in visibleCells {
            if let index = indexByID[id], case .message = entries[index] { cell.highlight(query) }
        }
        requestFindPayloads()
    }

    func requestFindPayloads() {
        guard !findQuery.isEmpty, let input else { return }
        let rows = input.items.flatMap { item -> [TranscriptRow] in
            switch item { case .message(let row): return [row]; case .work(_, let rows): return rows }
        }
        let ids = Set(rows.filter { !RenderedMessage.deferredDisclosureKeys($0.message).isEmpty }.map { $0.message.id })
        if !ids.isEmpty { input.loadPayloads(Array(ids)) }
    }

    private func clearFindDisclosure() {
        findWork.removeAll()
        findToolGroups.removeAll()
        findBlocks.removeAll()
    }

    func revealFindResult(_ id: String) -> String {
        guard !findQuery.isEmpty else { return id }
        clearFindDisclosure()
        for item in input?.items ?? [] {
            switch item {
            case .message(let row) where row.id == id:
                return revealFindFragment(row)
            case .work(let turn, let rows):
                let raw = rows.first(where: { $0.id == id })
                func match(_ range: TranscriptBlockRange) -> TranscriptRow? {
                    if let raw { return raw.sliceIfMatching(range, query: findQuery) }
                    guard range.id == id else { return nil }
                    return rows.first(where: { $0.message.id == range.messageId })?.slice(range)
                }
                for step in turn.workSteps {
                    switch step {
                    case .blocks(let range):
                        if let fragment = match(range) {
                            findWork.insert(turn.id)
                            return revealFindFragment(fragment)
                        }
                    case .toolGroup(let group):
                        if let fragment = group.calls.lazy.compactMap(match).first {
                            findWork.insert(turn.id)
                            findToolGroups.insert(group.id)
                            return revealFindFragment(fragment)
                        }
                    }
                }
                if let raw, turn.workSteps.isEmpty {
                    findWork.insert(turn.id)
                    return revealFindFragment(raw)
                }
            default: continue
            }
        }
        return id
    }

    private func revealFindFragment(_ row: TranscriptRow) -> String {
        findBlocks[row.id] = TranscriptSearch.disclosureKeys(in: row.message, query: findQuery)
        rebuildEntries()
        return row.id
    }

    func textView(_ view: NSTextView, menu: NSMenu, for event: NSEvent, at charIndex: Int) -> NSMenu? {
        var ancestor: NSView? = view
        while let current = ancestor, !(current is TranscriptCellView) { ancestor = current.superview }
        guard let rowID = (ancestor as? TranscriptCellView)?.rowID, let row = indexByID[rowID], case .message(let message) = entries[row] else { return menu }
        return messageMenu(message, menu: menu)
    }

    func messageMenu(_ message: TranscriptRow, menu: NSMenu = NSMenu()) -> NSMenu {
        var leading: [NSMenuItem] = []
        if message.message.role == .user, let edit = input?.editMessage(message.message.id) {
            let item = NSMenuItem(title: L10n.text("编辑消息…"), action: #selector(editMessage(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = edit
            leading.append(item)
        }
        if message.message.role == .user, let remove = input?.deleteMessage(message.message.id) {
            let item = NSMenuItem(title: L10n.text("删除消息…"), action: #selector(editMessage(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = remove
            leading.append(item)
        }
        let source = message.message.copiedText
        if !source.isEmpty {
            let item = NSMenuItem(title: L10n.text("拷贝整条消息"), action: #selector(copyMessage(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = source
            leading.append(item)
        }
        guard !leading.isEmpty else { return menu }
        for (index, item) in leading.enumerated() { menu.insertItem(item, at: index) }
        menu.insertItem(.separator(), at: leading.count)
        return menu
    }

    @objc func editMessage(_ sender: NSMenuItem) {
        (sender.representedObject as? () -> Void)?()
    }

    @objc func copyMessage(_ sender: NSMenuItem) {
        guard let source = sender.representedObject as? String else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(source, forType: .string)
    }


    func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
        if let url = link as? URL, let conversation = TranscriptConversationLink.conversation(url) {
            input?.openConversation(conversation)
            return true
        }
        let original: String
        if let url = link as? URL { original = url.absoluteString } else if let string = link as? String { original = string } else { return false }
        if let target = CohubSessionLink.conversationID(from: original, currentConversationID: input?.conversationID) {
            input?.openConversation(target)
            return true
        }
        if URL(string: original)?.scheme == "agents" {
            input?.openAgentURI(original)
            return true
        }
        if let destination = TranscriptFileLink.externalURL(original) {
            if input?.openRemotePage(destination) == true { return true }
            return NSWorkspace.shared.open(destination)
        }
        var view: NSView? = textView
        while let current = view {
            if let cell = current as? TranscriptCellView,
               let id = cell.rowID, let index = indexByID[id],
               case .message(let row) = entries[index] {
                input?.openFile(row.message, .link(href: original))
                return true
            }
            view = current.superview
        }
        return true
    }

}

@MainActor
private extension TranscriptRow {
    func sliceIfMatching(_ range: TranscriptBlockRange, query: String) -> TranscriptRow? {
        guard range.messageId == message.id, let fragment = slice(range),
              TranscriptSearch.matches(fragment.message, query: query) else { return nil }
        return fragment
    }
}
