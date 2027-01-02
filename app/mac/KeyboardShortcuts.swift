import AppKit
import Combine

struct Shortcut: Codable, Hashable {
    struct Modifiers: OptionSet, Codable, Hashable {
        let rawValue: Int
        static let command = Modifiers(rawValue: 1)
        static let shift = Modifiers(rawValue: 2)
        static let option = Modifiers(rawValue: 4)
        static let control = Modifiers(rawValue: 8)
    }
    private static let named: [String: (glyph: String, code: UInt16)] = [
        "return": ("↩", 36), "escape": ("⎋", 53), "delete": ("⌫", 51), "tab": ("⇥", 48),
        "space": (L10n.text("空格键"), 49), "leftArrow": ("←", 123), "rightArrow": ("→", 124),
        "downArrow": ("↓", 125), "upArrow": ("↑", 126), "home": ("↖", 115),
        "end": ("↘", 119), "pageUp": ("⇞", 116), "pageDown": ("⇟", 121),
    ]

    var key: String
    var modifiers: Modifiers

    init(_ key: String, _ modifiers: Modifiers = .command) {
        self.key = key
        self.modifiers = modifiers
    }

    static func code(named key: String) -> UInt16? { named[key]?.code }

    init?(event: NSEvent) {
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        var modifiers: Modifiers = []
        if flags.contains(.command) { modifiers.insert(.command) }
        if flags.contains(.shift) { modifiers.insert(.shift) }
        if flags.contains(.option) { modifiers.insert(.option) }
        if flags.contains(.control) { modifiers.insert(.control) }
        let code = event.keyCode == 76 ? 36 : event.keyCode
        if let name = Self.named.first(where: { $0.value.code == code })?.key {
            self.init(name, modifiers)
        } else if let character = event.characters(byApplyingModifiers: [])?.lowercased(), character.count == 1,
                  let scalar = character.unicodeScalars.first, !CharacterSet.controlCharacters.contains(scalar),
                  !(0xF700...0xF8FF).contains(scalar.value) {
            self.init(character, modifiers)
        } else {
            return nil
        }
    }

    var isUsable: Bool { key == "escape" || !modifiers.isDisjoint(with: [.command, .control, .option]) }

    var appKitKey: String {
        guard Self.named[key] != nil else { return key }
        switch key {
        case "return": return "\r"
        case "escape": return "\u{1b}"
        case "delete": return "\u{08}"
        case "tab": return "\t"
        case "space": return " "
        case "leftArrow": return "\u{f702}"
        case "rightArrow": return "\u{f703}"
        case "downArrow": return "\u{f701}"
        case "upArrow": return "\u{f700}"
        case "home": return "\u{f729}"
        case "end": return "\u{f72b}"
        case "pageUp": return "\u{f72c}"
        case "pageDown": return "\u{f72d}"
        default: return ""
        }
    }

    var appKitModifiers: NSEvent.ModifierFlags {
        var flags: NSEvent.ModifierFlags = []
        if modifiers.contains(.command) { flags.insert(.command) }
        if modifiers.contains(.shift) { flags.insert(.shift) }
        if modifiers.contains(.option) { flags.insert(.option) }
        if modifiers.contains(.control) { flags.insert(.control) }
        return flags
    }

    var title: String {
        var text = ""
        if modifiers.contains(.control) { text += "⌃" }
        if modifiers.contains(.option) { text += "⌥" }
        if modifiers.contains(.shift) { text += "⇧" }
        if modifiers.contains(.command) { text += "⌘" }
        return text + (Self.named[key]?.glyph ?? key.uppercased())
    }

    fileprivate var conflictEquivalent: Shortcut {
        self == Shortcut("=", [.command, .shift]) ? Shortcut("+") : self
    }
}

enum SendMode: String, Codable, CaseIterable, Identifiable {
    case returnSends, commandReturnSends
    var id: Self { self }
    var title: String {
        switch self {
        case .returnSends: L10n.text("Return 发送，⇧Return 换行")
        case .commandReturnSends: L10n.text("⌘Return 发送，Return 换行")
        }
    }
    var sendKey: String { self == .returnSends ? "Return" : "⌘Return" }
    var steerKey: String { self == .returnSends ? "⌘Return" : "⌥⌘Return" }
}

@MainActor final class KeyboardShortcutSettings: ObservableObject {
    static let shared = KeyboardShortcutSettings()

    private struct File: Codable {
        static let schema = 1
        var schema = File.schema
        var shortcuts: [String: Shortcut?]
        var sendMode: SendMode?
    }

    static let reserved: [Shortcut: String] = [
        Shortcut("q"): L10n.text("退出 Velune"), Shortcut("h"): L10n.text("隐藏 Velune"), Shortcut("h", [.command, .option]): L10n.text("隐藏其他"),
        Shortcut(","): L10n.text("设置"), Shortcut("m"): L10n.text("最小化"), Shortcut("z"): L10n.text("撤销"), Shortcut("z", [.command, .shift]): L10n.text("重做"),
        Shortcut("x"): L10n.text("剪切"), Shortcut("c"): L10n.text("拷贝"), Shortcut("v"): L10n.text("粘贴"), Shortcut("a"): L10n.text("全选"),
        Shortcut("s", [.command, .control]): L10n.text("显示边栏"), Shortcut("f", [.command, .control]): L10n.text("进入全屏幕"),
        Shortcut("return"): L10n.text("发送消息与插入本轮"), Shortcut("return", [.command, .option]): L10n.text("插入本轮"),
        Shortcut("upArrow", .option): L10n.text("编辑最后一条排队消息"),
    ]
    private static let zoomInAlias = Shortcut("=")
    var recordedCommand: ShortcutCommand?

    @Published private(set) var changed: [ShortcutCommand: Shortcut?] = [:]
    @Published private(set) var sendMode = SendMode.returnSends
    private var url: URL?
    private var problemTransport: Transport?
    private var failed: ((Error) -> Void)?
    private var canWrite = true

    func load(home: URL?, problemTransport: Transport? = nil, failed: @escaping (Error) -> Void) {
        url = home?.appendingPathComponent("mac-shortcuts.json")
        self.failed = failed
        self.problemTransport = problemTransport
        guard let url, FileManager.default.fileExists(atPath: url.path) else { canWrite = true; return }
        let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
        guard let data = try? Data(contentsOf: url),
              let file = try? JSONDecoder().decode(File.self, from: data), file.schema == File.schema else {
            canWrite = ProblemWork.$current.withValue(attempt) { UnreadableStateFile.replaceWithDefaults(url, report: failed) }
            return
        }
        sendMode = file.sendMode ?? .returnSends
        changed = Dictionary(uniqueKeysWithValues: file.shortcuts.compactMap { name, shortcut in
            ShortcutCommand(rawValue: name).map { ($0, shortcut) }
        })
    }

    func shortcut(_ command: ShortcutCommand) -> Shortcut? { Self.shortcut(command, changed: changed) }

    static func shortcut(_ command: ShortcutCommand, changed: [ShortcutCommand: Shortcut?]) -> Shortcut? {
        if let shortcut = changed[command] { return shortcut }
        guard let standard = command.standard else { return nil }
        if ShortcutCommand.laterDefaults.contains(command), changed.contains(where: {
            $0.key != command && $0.value?.conflictEquivalent == standard.conflictEquivalent
        }) { return nil }
        return standard
    }

    func help(_ text: String, _ command: ShortcutCommand) -> String {
        shortcut(command).map { L10n.text("{0}（{1}）", text, $0.title) } ?? text
    }

    func holder(of shortcut: Shortcut, except command: ShortcutCommand) -> String? {
        if let name = Self.reserved[shortcut] { return name }
        if let holder = ShortcutCommand.allCases.first(where: {
            $0 != command && self.shortcut($0)?.conflictEquivalent == shortcut.conflictEquivalent
        }) { return holder.title }
        if command != .zoomIn, shortcut == Self.zoomInAlias, self.shortcut(.zoomIn) == ShortcutCommand.zoomIn.standard {
            return ShortcutCommand.zoomIn.title
        }
        return nil
    }

    var usesZoomInAlias: Bool {
        recordedCommand == nil && shortcut(.zoomIn) == ShortcutCommand.zoomIn.standard
            && holder(of: Self.zoomInAlias, except: .zoomIn) == nil
    }

    func set(_ shortcut: Shortcut?, for command: ShortcutCommand) {
        if shortcut == command.standard { changed[command] = nil } else { changed[command] = .some(shortcut) }
        write()
    }

    func reset(_ command: ShortcutCommand) {
        changed[command] = nil
        write()
    }

    func resetAll() {
        changed = [:]
        write()
    }

    func setSendMode(_ mode: SendMode) {
        guard mode != sendMode else { return }
        sendMode = mode
        write()
    }

    private func write() {
        guard canWrite, let url else { return }
        let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            let file = File(shortcuts: Dictionary(uniqueKeysWithValues: changed.map { ($0.key.rawValue, $0.value) }), sendMode: sendMode)
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            try encoder.encode(file).write(to: url, options: .atomic)
        } catch { ProblemWork.$current.withValue(attempt) { failed?(error) } }
    }
}
