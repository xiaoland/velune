import Foundation

struct LibrarySkillFile: Identifiable, Equatable, Sendable {
    let id = UUID()
    var path: String
    var text: String?
    var bytes: Data
    var executable: Bool

    init(path: String, text: String, executable: Bool = false) {
        self.path = path; self.text = text; bytes = Data(); self.executable = executable
    }

    /// A file that is not valid UTF-8 is shown but never edited, so its bytes round-trip untouched.
    init(path: String, bytes: Data, executable: Bool) {
        self.path = path; self.bytes = bytes; self.executable = executable
        text = String(data: bytes, encoding: .utf8)
    }

    var isBinary: Bool { text == nil }
    var encoded: Data { text.map { Data($0.utf8) } ?? bytes }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.path == rhs.path && lhs.text == rhs.text && lhs.bytes == rhs.bytes && lhs.executable == rhs.executable
    }
}

struct LibraryKeyValue: Identifiable, Equatable, Sendable {
    let id = UUID()
    var key: String
    var value: String

    static func == (lhs: Self, rhs: Self) -> Bool { lhs.key == rhs.key && lhs.value == rhs.value }
}

/// The edit-time form of any template; the fields a kind does not use stay empty.
struct LibraryDraft: Equatable, Sendable {
    enum ModelSource: Hashable, Sendable { case inherit, native, velune }

    var id = ""
    var kind: LibraryKind
    var name = ""
    var body = ""
    var description = ""
    var argumentHint = ""
    var modelSource = ModelSource.inherit
    var model = ""
    var veluneModel = ""
    var tools = ""
    var effort = ""
    var skills: [String] = []
    var skillFiles: [LibrarySkillFile] = []
    var isHTTP = false
    var command = ""
    var arguments = ""
    var url = ""
    var cwd = ""
    var pattern = ""
    var hookEvent = "PreToolUse"
    var hookMatcher = ""
    var timeout = ""
    var pairs: [LibraryKeyValue] = []

    init(kind: LibraryKind) {
        self.kind = kind
        if kind == .skills { skillFiles = [LibrarySkillFile(path: "SKILL.md", text: "---\nname: \ndescription: \n---\n\n")] }
    }

    var isNew: Bool { id.isEmpty }
}

/// One open editor. The saved copy is what the host holds, so leaving is only risky when they differ.
struct LibrarySession: Equatable, Sendable {
    var draft: LibraryDraft
    var saved: LibraryDraft
    /// The MCP JSON text could not be parsed; the draft is out of step with what the user sees.
    var invalidJSON: String?

    init(draft: LibraryDraft, saved: LibraryDraft? = nil) {
        self.draft = draft
        self.saved = saved ?? draft
    }

    var isDirty: Bool { invalidJSON != nil || draft != saved }
    var canSave: Bool { invalidJSON == nil && !draft.name.trimmingCharacters(in: .whitespaces).isEmpty }
}

struct LibraryEditKey: Hashable, Sendable {
    let peer: String
    let id: String  // a template id, or "new:" plus the kind for an unsaved resource
    static func template(_ peer: String, _ id: String) -> Self { Self(peer: peer, id: id) }
    static func new(_ peer: String, _ kind: LibraryKind) -> Self { Self(peer: peer, id: "new:" + kind.rawValue) }
}

/// Edits survive navigating away and switching settings pages, and never mix across devices.
struct LibraryEdits: Equatable, Sendable {
    private(set) var sessions: [LibraryEditKey: LibrarySession] = [:]

    subscript(key: LibraryEditKey) -> LibrarySession? {
        get { sessions[key] }
        set { sessions[key] = newValue }
    }

    mutating func remove(_ key: LibraryEditKey) { sessions[key] = nil }

    func isDirty(_ key: LibraryEditKey) -> Bool { sessions[key]?.isDirty ?? false }
    var hasUnsaved: Bool { sessions.values.contains { $0.isDirty } }
    func unsavedKeys(peer: String) -> [LibraryEditKey] { sessions.filter { $0.key.peer == peer && $0.value.isDirty }.map(\.key) }

    /// A save moves the session from its provisional key to the id the host assigned.
    mutating func saved(_ key: LibraryEditKey, id: String, sent: LibraryDraft) {
        guard var session = sessions.removeValue(forKey: key) else { return }
        session.draft.id = id
        session.saved = sent
        session.saved.id = id
        sessions[.template(key.peer, id)] = session
    }
}
