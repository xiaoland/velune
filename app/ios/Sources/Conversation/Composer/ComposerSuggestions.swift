import UIKit

/// The owning editor keeps first responder while this list follows its insertion point.
@MainActor
final class ComposerSuggestions: NSObject, UICollectionViewDelegate {
    private struct Token: Equatable {
        let range: NSRange
        let query: String
        let isCommand: Bool
    }
    private struct Item {
        let row: WorkspacePanelList.Row
        var insertion: String?
        var command: WorkspaceCommand?
    }

    private static let commands: [(String, WorkspaceCommand)] = [
        ("model", .chooseModel), ("effort", .chooseEffort), ("permission", .choosePermission), ("runtime", .chooseRuntime),
        ("new", .newConversation), ("continue", .continueTurn), ("compact", .compactContext), ("side", .sideChat), ("btw", .sideChat),
        ("cwd", .executionSettings),
        ("stop", .stop), ("attach", .attach), ("open", .openConversation), ("find", .find),
        ("commands", .commandPalette), ("keys", .shortcutHelp)
    ]
    private weak var editor: UITextView?
    private weak var workspace: WorkspaceController?
    private weak var model: ConversationModel?
    private let list = WorkspacePanelList()
    private var token: Token?
    private var dismissed: Token?
    private var items: [Item] = []
    private var selection: String?
    private var runtime: String?
    var openLocation: (() -> Void)?
    var didInsert: ((UITextView) -> Void)?
    private var fileTarget: ConversationComposerSession.FileTarget?
    private var fileResult: Result<[String], Error>?
    private var fileTask: Task<Void, Never>?
    var visible: Bool { list.superview != nil }
    var hasChoice: Bool { selection != nil }
    var hasReferenceChoice: Bool { hasChoice && token?.isCommand == false }

    init(editor: UITextView, model: ConversationModel, workspace: WorkspaceController?) {
        self.editor = editor
        self.model = model
        self.workspace = workspace
        super.init()
        list.delegate = self
        list.backgroundColor = .systemBackground
        list.layer.cornerRadius = 10
        list.layer.borderWidth = 1
        list.layer.borderColor = UIColor.separator.cgColor
        list.accessibilityIdentifier = "composer-suggestions"
    }

    func update() {
        guard let editor, let model, let workspace, workspace.model === model, editor.isFirstResponder,
              editor.isEditable, editor.markedTextRange == nil, let window = editor.window else { hide(); return }
        guard let current = Self.token(in: editor) else { dismissed = nil; hide(); return }
        guard dismissed != current else { return }
        dismissed = nil
        let changed = token != current
        token = current
        runtime = model.runtimeID
        let next: [Item]
        if current.isCommand {
            cancelFiles()
            next = Self.commands.compactMap { name, command in
                let title = name == "cwd" ? L10n.text("执行位置") : command.title(for: model)
                guard resolveCommand(command, name: name, token: current, text: editor.text ?? "",
                                     model: model, workspace: workspace) != nil,
                      Self.matches(current.query, [name, title] + command.searchTerms) else { return nil }
                let detail = [title, command.shortcutTitle].compactMap { $0 }.joined(separator: L10n.text("，"))
                return Item(row: .init(id: name, title: "/" + name, detail: detail, symbol: "command"), command: command)
            }
        } else {
            next = referenceItems(current.query, model: model, workspace: workspace)
        }
        guard !next.isEmpty else { list.removeFromSuperview(); items = []; selection = nil; return }
        items = next
        if changed || !next.contains(where: { $0.row.id == selection && $0.row.enabled }) {
            selection = next.first { $0.row.enabled }?.row.id
        }
        if list.superview == nil { window.addSubview(list) }
        list.apply([.init(id: "suggestions", rows: next.map(\.row))]) { [weak self] in self?.select(scroll: false) }
        position()
    }

    private func resolveCommand(_ command: WorkspaceCommand, name: String, token: Token, text: String,
                                model: ConversationModel, workspace: WorkspaceController) -> (() -> Void)? {
        let newPeer = command == .newConversation ? workspace.newConversationPeer : nil
        guard composerSlashAllows(name: name, remainingText: (text as NSString).replacingCharacters(in: token.range, with: ""),
                                  hasAttachments: model.composer.hasAttachments, startsDraft: token.range.location == 0,
                                  newTargetReusesDraft: model.isNew && newPeer == model.peer) else { return nil }
        if command == .newConversation {
            guard let newPeer else { return nil }
            return { workspace.newConversation(on: newPeer, placement: .newTab) }
        }
        if name == "cwd" { return !model.isNew || !model.busy && !model.composer.discardingDraft ? openLocation : nil }
        return workspace.action(for: command)
    }

    private func referenceItems(_ query: String, model: ConversationModel, workspace: WorkspaceController) -> [Item] {
        let projects = workspace.browser(for: model)?.workingDirectoryProjects[model.runtimeID] ?? []
        var result = projects.compactMap { project -> Item? in
            let path = project.directories.first ?? (project.project.hasPrefix("/") ? project.project : nil)
            guard Self.matches(query, [project.name] + project.directories + [project.project]) else { return nil }
            if let reference = Self.spaceReference(project) {
                return .init(row: .init(id: "space:" + project.project, title: project.name,
                                        detail: L10n.text("Cohub 空间"), symbol: "square.stack.3d.up"), insertion: reference + " ")
            }
            guard let path else { return nil }
            return .init(row: .init(id: "project:" + project.project, title: project.name, detail: path, symbol: "folder"), insertion: path + " ")
        }
        let target = model.composer.fileTarget
        if fileTarget != target {
            cancelFiles()
            fileTarget = target
            if let target {
                fileTask = Task { [weak self, model] in
                    let result: Result<[String], Error>
                    do { result = .success(try await model.composer.completeFiles(target)) }
                    catch { result = .failure(error) }
                    guard !Task.isCancelled, let self, fileTarget == target else { return }
                    fileResult = result
                    update()
                }
            }
        }
        let files: [Item]
        switch fileResult {
        case .success(let paths):
            // Eager on purpose: a lazy filter re-runs its predicate, and the
            // insert below would answer differently the second time.
            var seen = Set<String>()
            var matched: [String] = []
            for path in paths where matched.count < 40 && Self.matches(query, [path]) && seen.insert(path).inserted {
                matched.append(path)
            }
            files = matched.map { path in
                let file = path as NSString
                return Item(row: .init(id: "file:" + path, title: file.lastPathComponent,
                                       detail: file.deletingLastPathComponent, symbol: "doc"), insertion: path + " ")
            }
        case .failure(let error):
            files = [.init(row: .init(id: "file-error", title: L10n.text("文件建议不可用"),
                                      detail: mobileError(error), enabled: false))]
        case nil:
            files = target == nil ? [] : [.init(row: .init(id: "file-loading", title: L10n.text("正在读取工作目录…"), enabled: false))]
        }
        result = Array(result.prefix(10))
        return result + files
    }

    private static func spaceReference(_ project: WorkingDirectoryProject) -> String? {
        let prefix = "cohub-space:"
        guard project.canSelectProject, project.project.hasPrefix(prefix) else { return nil }
        let payload = String(project.project.dropFirst(prefix.count))
        let pair = try? JSONDecoder().decode([String].self, from: Data(payload.utf8))
        let id = pair?.dropFirst().first ?? payload
        guard !id.isEmpty else { return nil }
        let title = project.name.components(separatedBy: .newlines).joined(separator: " ")
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "[", with: "\\[")
            .replacingOccurrences(of: "]", with: "\\]")
        return "@[\(title)](cohub://spaces/\(id))"
    }

    private static func matches(_ query: String, _ terms: [String]) -> Bool {
        query.isEmpty || terms.contains { $0.localizedCaseInsensitiveContains(query) }
    }

    private static func token(in editor: UITextView) -> Token? {
        let text = (editor.text ?? "") as NSString
        let caret = editor.selectedRange
        guard caret.length == 0, caret.location > 0, caret.location <= text.length else { return nil }
        if let slash = ComposerSlashToken.atCaret(in: text, selection: caret) {
            return Token(range: slash.range, query: slash.query, isCommand: true)
        }
        let prefix = text.substring(to: caret.location)
        let suffix = text.substring(from: caret.location).prefix { !$0.isWhitespace }
        let token = String(prefix.reversed().prefix { !$0.isWhitespace }.reversed())
        guard token.first == "@" else { return nil }
        let range = NSRange(location: caret.location - token.utf16.count, length: token.utf16.count + suffix.utf16.count)
        return Token(range: range, query: String(token.dropFirst()), isCommand: false)
    }

    func position() {
        guard let editor, let window = list.superview, let range = editor.selectedTextRange else { return }
        let caret = editor.convert(editor.caretRect(for: range.start), to: window)
        let area = window.safeAreaLayoutGuide.layoutFrame.insetBy(dx: 8, dy: 4)
        let width = min(area.width, 370)
        let height = min(CGFloat(items.count) * 52, 236)
        let room = caret.minY - area.minY - 4
        let top = room >= 52 ? caret.minY - min(height, room) - 4 : caret.maxY + 4
        let available = room >= 52 ? room : area.maxY - top
        list.frame = CGRect(x: max(area.minX, min(caret.minX, area.maxX - width)), y: top,
                            width: width, height: max(0, min(height, available)))
    }

    private func cancelFiles() {
        fileTask?.cancel()
        fileTask = nil
        fileTarget = nil
        fileResult = nil
    }

    func hide() {
        list.removeFromSuperview()
        if token != nil { cancelFiles() }
        token = nil
        runtime = nil
        items = []
        selection = nil
    }

    func dismiss() {
        dismissed = token
        hide()
    }

    func move(_ delta: Int) {
        let ids = items.filter { $0.row.enabled }.map { $0.row.id }
        guard let selection, let index = ids.firstIndex(of: selection) else { return }
        self.selection = ids[(index + delta + ids.count) % ids.count]
        select(scroll: true)
    }

    private func select(scroll: Bool) {
        let path = items.firstIndex { $0.row.id == selection }.map { IndexPath(item: $0, section: 0) }
        list.selectItem(at: path, animated: false, scrollPosition: scroll ? .centeredVertically : [])
    }

    func accept() {
        guard let selection else { return }
        accept(selection)
    }

    private func accept(_ id: String) {
        guard let editor, let workspace, let model, workspace.model === model, runtime == model.runtimeID,
              editor.isFirstResponder, editor.markedTextRange == nil,
              let current = Self.token(in: editor), current == token,
              let item = items.first(where: { $0.row.id == id && $0.row.enabled }),
              let start = editor.position(from: editor.beginningOfDocument, offset: current.range.location),
              let end = editor.position(from: start, offset: current.range.length),
              let range = editor.textRange(from: start, to: end) else { hide(); return }
        let dispatch: (() -> Void)?
        if let command = item.command {
            guard let action = resolveCommand(command, name: id, token: current, text: editor.text ?? "",
                                              model: model, workspace: workspace) else { hide(); return }
            dispatch = action
        } else {
            guard fileTarget == model.composer.fileTarget else { hide(); return }
            dispatch = nil
        }
        hide()
        let replacement = item.insertion ?? ""
        editor.replace(range, withText: replacement)
        editor.selectedRange = NSRange(location: current.range.location + replacement.utf16.count, length: 0)
        didInsert?(editor)
        dispatch?()
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        items.contains { $0.row.id == list.item(at: indexPath) && $0.row.enabled }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        if let id = list.item(at: indexPath) { accept(id) }
    }

    deinit { fileTask?.cancel() }
}
