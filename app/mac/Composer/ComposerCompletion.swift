import AppKit
import VeluneBindings

enum CohubSpaceReference {
    static func spaceID(fromProjectKey key: String) -> String? {
        let prefix = "cohub-space:"
        guard key.hasPrefix(prefix) else { return nil }
        let payload = String(key.dropFirst(prefix.count))
        if let data = payload.data(using: .utf8),
           let pair = try? JSONDecoder().decode([String].self, from: data),
           pair.count >= 2, !pair[1].isEmpty {
            return pair[1]
        }
        return payload.isEmpty ? nil : payload
    }

    static func escapeLabel(_ label: String) -> String {
        label
            .replacingOccurrences(of: "\r\n", with: " ")
            .replacingOccurrences(of: "\n", with: " ")
            .replacingOccurrences(of: "\r", with: " ")
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "[", with: "\\[")
            .replacingOccurrences(of: "]", with: "\\]")
    }

    static func mentionMarkdown(name: String, spaceID: String) -> String {
        "@[\(escapeLabel(name))](cohub://spaces/\(spaceID))"
    }
}

struct ComposerCompletion: Equatable {
    enum Kind: Equatable { case command, reference }
    enum ItemKind: Equatable { case command, space, project, file, status }
    struct Item: Equatable, Identifiable {
        let id: String
        let title: String
        var detail: String? = nil
        var shortcut: String? = nil
        var insertion: String? = nil
        var symbol: String? = nil
        var kind: ItemKind = .file
        var enabled = true
    }
    let kind: Kind
    let range: NSRange
    var items: [Item]
    var selected = 0
}

enum ComposerSlashCommand {
    static let all: [(name: String, command: ShortcutCommand)] = [
        ("model", .chooseModel), ("effort", .chooseEffort), ("permission", .choosePermission), ("runtime", .chooseRuntime),
        ("cwd", .chooseWorkingDirectory),
        ("new", .newConversation), ("continue", .continueTurn), ("compact", .compactContext), ("side", .sideChat), ("btw", .sideChat), ("stop", .stop), ("attach", .attach),
        ("open", .openConversation), ("find", .find), ("commands", .commandPalette), ("keys", .shortcutHelp),
    ]
}

@MainActor final class WorkingDirectoryFiles {
    struct Request: Hashable, Sendable {
        let transport: Transport
        let configuration: UInt64
        let runtimeID: String
        let conversationID: String?
        let directory: String?

        static func == (lhs: Self, rhs: Self) -> Bool {
            lhs.transport === rhs.transport && lhs.configuration == rhs.configuration && lhs.runtimeID == rhs.runtimeID
                && lhs.conversationID == rhs.conversationID && lhs.directory == rhs.directory
        }

        func hash(into hasher: inout Hasher) {
            hasher.combine(ObjectIdentifier(transport))
            hasher.combine(configuration)
            hasher.combine(runtimeID)
            hasher.combine(conversationID)
            hasher.combine(directory)
        }
    }

    static let shared = WorkingDirectoryFiles()
    private var cache: [Request: (result: Result<[String], Error>, read: Date)] = [:]
    private var readers: [Request: [ObjectIdentifier: () -> Void]] = [:]

    func files(for request: Request, owner: ComposerModel, ready: @escaping () -> Void) -> Result<[String], Error>? {
        cache = cache.filter { Date().timeIntervalSince($0.value.read) < 60 }
        if let cached = cache[request] { return cached.result }
        let inFlight = readers[request] != nil
        readers[request, default: [:]][ObjectIdentifier(owner)] = ready
        guard !inFlight else { return nil }
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result {
                try request.transport.completeAgentFiles(runtimeID: request.runtimeID, conversationID: request.conversationID, directory: request.directory)
            }
            DispatchQueue.main.async {
                self.cache[request] = (result, Date())
                if let waiting = self.readers.removeValue(forKey: request) {
                    for notify in waiting.values { notify() }
                }
            }
        }
        return nil
    }
}

extension ComposerModel {
    func updateCompletion() {
        guard let view = textView, !view.hasMarkedText(), view.selectedRange().length == 0, !completionDismissed else { return setCompletion(nil) }
        let text = view.string
        let string = text as NSString
        let caret = min(view.selectedRange().location, string.length)
        if let slash = ComposerSlashToken.atCaret(in: string, selection: view.selectedRange()) {
            let query = slash.query.lowercased()
            let actions = ComposerSlashCommand.all.filter {
                resolveSlashAction($0, token: slash, text: string) != nil
            }
            let shortcuts = KeyboardShortcutSettings.shared
            func title(for command: ShortcutCommand) -> String {
                command == .stop ? store?.stopTitle ?? command.title : command.title
            }
            let matched = query.isEmpty ? actions : actions.enumerated()
                .compactMap { index, entry in FuzzyMatch.score(query, [entry.name, title(for: entry.command)] + entry.command.searchTerms).map { (entry, $0, index) } }
                .sorted { $0.1 != $1.1 ? $0.1 > $1.1 : $0.2 < $1.2 }.map(\.0)
            let items = matched.map { entry in
                ComposerCompletion.Item(id: entry.name, title: "/" + entry.name, detail: title(for: entry.command),
                                        shortcut: shortcuts.shortcut(entry.command)?.title, kind: .command)
            }
            return setCompletion(items.isEmpty ? nil : ComposerCompletion(kind: .command, range: slash.range, items: items))
        }
        var start = caret
        while start > 0, let scalar = UnicodeScalar(string.character(at: start - 1)), !CharacterSet.whitespacesAndNewlines.contains(scalar) { start -= 1 }
        guard start < caret, string.character(at: start) == 64 else { return setCompletion(nil) }
        let query = string.substring(with: NSRange(location: start + 1, length: caret - start - 1))
        let range = NSRange(location: start, length: caret - start)
        setCompletion(referenceCompletion(query: query, range: range))
    }

    private func resolveSlashAction(_ entry: (name: String, command: ShortcutCommand),
                                    token: ComposerSlashToken, text: NSString) -> SlashDispatch? {
        guard composerSlashAllows(name: entry.name, remainingText: text.replacingCharacters(in: token.range, with: ""),
                                  hasAttachments: !attachments.isEmpty, startsDraft: token.range.location == 0,
                                  newTargetReusesDraft: false) else { return nil }
        return resolveSlash?(entry.command)
    }

    private func referenceCompletion(query: String, range: NSRange) -> ComposerCompletion? {
        if usesCohubSpaces {
            let items = cohubSpaceReferenceItems(query: query)
            return items.isEmpty ? nil : ComposerCompletion(kind: .reference, range: range, items: items)
        }
        let projectItems = nonCohubProjectReferenceItems(query: query)
        guard let runtimeID = targetRuntimeID, let request = store?.agentFileCompletion(runtimeID: runtimeID) else {
            let items = Array(projectItems.prefix(50).map(\.item))
            return items.isEmpty ? nil : ComposerCompletion(kind: .reference, range: range, items: items)
        }
        guard let result = WorkingDirectoryFiles.shared.files(for: request, owner: self, ready: { [weak self] in
            guard let self, completion?.kind == .reference else { return }
            updateCompletion()
        }) else {
            let loading = ComposerCompletion.Item(id: "status:loading", title: L10n.text("正在读取工作目录…"), symbol: "hourglass", kind: .status, enabled: false)
            return ComposerCompletion(kind: .reference, range: range, items: Array(projectItems.prefix(49).map(\.item)) + [loading])
        }
        let files: [String]
        switch result {
        case .success(let paths): files = paths
        case .failure(let error):
            let unavailable = ComposerCompletion.Item(id: "status:unavailable", title: L10n.text("文件建议不可用"), detail: AppProblem.failure(error).localizedDetail, symbol: "exclamationmark.circle", kind: .status, enabled: false)
            return ComposerCompletion(kind: .reference, range: range, items: Array(projectItems.prefix(49).map(\.item)) + [unavailable])
        }
        let rankedFiles = Self.rankFiles(files, query).map { entry in
            (item: ComposerCompletion.Item(id: "file:\(entry.path)",
                                           title: (entry.path as NSString).lastPathComponent,
                                           detail: (entry.path as NSString).deletingLastPathComponent,
                                           insertion: entry.path + " ",
                                           symbol: "doc",
                                           kind: .file),
             score: entry.score,
             priority: 1,
             tieLength: entry.path.count)
        }
        let merged = Self.mergeReferenceCandidates(projectItems + rankedFiles, query: query)
        return merged.isEmpty ? nil : ComposerCompletion(kind: .reference, range: range, items: merged)
    }

    private func cohubSpaceReferenceItems(query: String) -> [ComposerCompletion.Item] {
        guard let runtimeID = targetRuntimeID else { return [] }
        let spaces = (store?.device.directory.workingDirectoryProjects[runtimeID] ?? []).filter(\.canSelectProject)
        return Self.rankProjects(spaces, query: query, extraTerms: { project in
            CohubSpaceReference.spaceID(fromProjectKey: project.project).map { [$0] } ?? []
        })
        .prefix(50)
        .compactMap { entry in
            guard let spaceID = CohubSpaceReference.spaceID(fromProjectKey: entry.project.project) else { return nil }
            return ComposerCompletion.Item(
                id: "space:\(entry.project.project)",
                title: entry.project.name,
                detail: L10n.text("Cohub 空间"),
                insertion: CohubSpaceReference.mentionMarkdown(name: entry.project.name, spaceID: spaceID) + " ",
                symbol: "square.stack.3d.up",
                kind: .space
            )
        }
    }

    private func nonCohubProjectReferenceItems(query: String) -> [(item: ComposerCompletion.Item, score: Int, priority: Int, tieLength: Int)] {
        guard let runtimeID = targetRuntimeID else { return [] }
        let projects = store?.device.directory.workingDirectoryProjects[runtimeID] ?? []
        return Self.rankProjects(projects, query: query, extraTerms: \.directories).compactMap { entry in
            let primaryPath = entry.project.directories.first ?? (entry.project.project.hasPrefix("/") ? entry.project.project : "")
            guard !primaryPath.isEmpty else { return nil }
            let item = ComposerCompletion.Item(
                id: "project:\(entry.project.project)",
                title: entry.project.name,
                detail: primaryPath,
                insertion: primaryPath + " ",
                symbol: "folder",
                kind: .project
            )
            return (item: item, score: entry.score, priority: 0, tieLength: entry.project.name.count)
        }
    }

    private static func rankProjects(_ projects: [WorkingDirectoryProject], query: String, extraTerms: (WorkingDirectoryProject) -> [String]) -> [(project: WorkingDirectoryProject, score: Int, index: Int)] {
        if query.isEmpty {
            return projects.enumerated().map { ($0.element, 0, $0.offset) }
        }
        return projects.enumerated()
            .compactMap { index, project in
                FuzzyMatch.score(query, [project.name] + extraTerms(project)).map { (project, $0, index) }
            }
            .sorted { $0.score != $1.score ? $0.score > $1.score : $0.index < $1.index }
    }

    private static func rankFiles(_ files: [String], _ query: String) -> [(path: String, score: Int)] {
        guard !query.isEmpty else { return files.prefix(50).map { ($0, 0) } }
        var scored: [(path: String, score: Int)] = []
        for path in files {
            if let score = FuzzyMatch.score(query, [(path as NSString).lastPathComponent, path]) { scored.append((path, score)) }
        }
        scored.sort { $0.score != $1.score ? $0.score > $1.score : $0.path.count < $1.path.count }
        return Array(scored.prefix(50))
    }

    private static func mergeReferenceCandidates(_ candidates: [(item: ComposerCompletion.Item, score: Int, priority: Int, tieLength: Int)], query: String) -> [ComposerCompletion.Item] {
        guard !query.isEmpty else { return Array(candidates.prefix(50).map(\.item)) }
        return candidates
            .sorted {
                if $0.score != $1.score { return $0.score > $1.score }
                if $0.priority != $1.priority { return $0.priority < $1.priority }
                return $0.tieLength < $1.tieLength
            }
            .prefix(50)
            .map(\.item)
    }

    private var targetRuntimeID: String? { store?.nextTurn?.runtimeId ?? store?.nextTurnAgentID ?? store?.loadedConversationRuntimeID }

    private var usesCohubSpaces: Bool {
        guard let store, let runtimeID = targetRuntimeID else { return false }
        return store.device.runtimeInstances.first(where: { $0.id == runtimeID })?.typeId == .cohub
    }

    func completionKey(_ event: NSEvent) -> Bool {
        guard var value = completion else { return false }
        let modifiers = event.modifierFlags.intersection([.command, .shift, .option, .control])
        guard modifiers.isEmpty else { return false }
        switch event.keyCode {
        case 126, 125:
            value.selected = (value.selected + (event.keyCode == 126 ? -1 : 1) + value.items.count) % value.items.count
            completion = value
        case 36, 76, 48:
            // Return accepts like Tab; Esc dismisses first to send a literal `/xxx` draft. IME composition keeps Return.
            if event.keyCode != 48, textView?.hasMarkedText() == true { return false }
            acceptCompletion(at: value.selected)
        case 53:
            completionDismissed = true
            setCompletion(nil)
        default: return false
        }
        return true
    }

    func acceptCompletion(at index: Int) {
        guard let value = completion, value.items.indices.contains(index), let view = textView else { return }
        let item = value.items[index]
        guard item.enabled else { NSSound.beep(); return }
        switch value.kind {
        case .command:
            let text = view.string as NSString
            guard view.window?.firstResponder === view, !view.hasMarkedText(),
                  let token = ComposerSlashToken.atCaret(in: text, selection: view.selectedRange()),
                  token.range == value.range,
                  let entry = ComposerSlashCommand.all.first(where: { $0.name == item.id }),
                  let dispatch = resolveSlashAction(entry, token: token, text: text) else { setCompletion(nil); return }
            dispatch {
                view.insertText("", replacementRange: token.range)
                self.setCompletion(nil)
            }
        case .reference:
            view.insertText(item.insertion ?? (item.id + " "), replacementRange: value.range)
        }
    }

    func setCompletion(_ value: ComposerCompletion?) {
        // Refreshing the same query keeps the choice; typing further starts again at the best match.
        if var value, let current = completion, current.kind == value.kind, current.range == value.range {
            value.selected = value.items.firstIndex { $0.id == current.items[safe: current.selected]?.id } ?? 0
            if value != completion { completion = value }
        } else if value != completion {
            completion = value
        }
    }
}

extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}
