import Foundation

/// The resource kinds a host's library manages. Plain values, so the rules
/// below run in a script without the Rust bindings or UIKit.
enum LibraryKind: String, CaseIterable, Sendable {
    case instructions, skills, mcp, subagents, commands, hooks, pathRules, outputStyles, commandPolicies
}

enum LibrarySync: Equatable, Sendable {
    case notEnabled
    case unsupported(String)
    case synced
    case pending
    case drifted([String])
    case missing([String])

    var isEnabled: Bool {
        switch self {
        case .notEnabled, .unsupported: false
        default: true
        }
    }

    /// The native copy was edited or removed behind the library's back.
    var needsAttention: Bool {
        switch self {
        case .drifted, .missing: true
        default: false
        }
    }
}

/// One row's summary across every agent it is enabled for.
enum LibrarySummary: Equatable, Sendable {
    case notEnabled, synced, pending, attention
}

struct LibraryItem: Equatable, Sendable {
    let id: String
    let name: String
    let kind: LibraryKind
}

struct LibraryRuntime: Equatable, Sendable {
    let id: String
    let name: String
    /// The agent kind rules match on; several instances of one agent share it.
    let kind: String
}

struct LibraryUnmanaged: Equatable, Sendable {
    let runtimeID: String
    let kind: LibraryKind
    let path: String
}

/// Templates, sync states, unmanaged files and agents of one completed read.
struct LibraryCatalog: Equatable, Sendable {
    let items: [LibraryItem]
    let runtimes: [LibraryRuntime]
    let unmanaged: [LibraryUnmanaged]
    private let states: [String: [String: LibrarySync]]

    init(items: [LibraryItem] = [], runtimes: [LibraryRuntime] = [], unmanaged: [LibraryUnmanaged] = [],
         states: [(template: String, runtime: String, state: LibrarySync)] = []) {
        self.items = items.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        self.runtimes = runtimes
        self.unmanaged = unmanaged
        var grouped: [String: [String: LibrarySync]] = [:]
        for entry in states { grouped[entry.template, default: [:]][entry.runtime] = entry.state }
        self.states = grouped
    }

    func items(of kind: LibraryKind) -> [LibraryItem] { items.filter { $0.kind == kind } }
    func item(_ id: String) -> LibraryItem? { items.first { $0.id == id } }
    func runtimeName(_ id: String) -> String { runtimes.first { $0.id == id }?.name ?? id }
    func state(_ template: String, _ runtime: String) -> LibrarySync { states[template]?[runtime] ?? .notEnabled }

    func summary(_ template: String) -> LibrarySummary {
        let values = Array((states[template] ?? [:]).values)
        if values.contains(where: \.needsAttention) { return .attention }
        if values.contains(.pending) { return .pending }
        if values.contains(.synced) { return .synced }
        return .notEnabled
    }

    func attentionCount(_ kind: LibraryKind) -> Int {
        items(of: kind).filter { summary($0.id) == .attention }.count
    }

    func unmanaged(of kind: LibraryKind, runtime: String? = nil) -> [LibraryUnmanaged] {
        unmanaged.filter { $0.kind == kind && (runtime == nil || $0.runtimeID == runtime) }
    }
}

/// What one apply, save or resolve did for one agent. Only the incomplete
/// outcomes need the user's attention; the wording for them is written in Rust.
enum LibraryOutcome: Equatable, Sendable {
    case done
    case conflict(paths: [String])
    case incomplete
}

struct LibraryReport: Equatable, Sendable {
    let runtimeID: String
    let outcome: LibraryOutcome
    var detail: String?
}

/// A report the user must be told about: the save or enable did not fully land.
struct LibraryIssue: Equatable, Sendable {
    let runtimeID: String
    let outcome: LibraryOutcome
    var detail: String?
}

extension LibraryReport {
    var issue: LibraryIssue? {
        switch outcome {
        case .done: nil
        default: LibraryIssue(runtimeID: runtimeID, outcome: outcome, detail: detail)
        }
    }
}

extension Sequence where Element == LibraryReport {
    var issues: [LibraryIssue] { compactMap(\.issue) }
    /// Agents whose native files clash with the library copy. Retried only after the user agrees to overwrite.
    var conflicts: [(runtimeID: String, paths: [String])] {
        compactMap { report in
            if case .conflict(let paths) = report.outcome { return (report.runtimeID, paths) }
            return nil
        }
    }
}

/// Catalogs stay per device: a read, a failure or a stale answer for one host never touches another's.
struct LibraryDeviceState: Equatable, Sendable {
    var catalog: LibraryCatalog?
    var failure: String?
    var refreshing = false
    fileprivate var generation = 0
}

struct LibraryDevices: Equatable, Sendable {
    private var states: [String: LibraryDeviceState] = [:]

    func state(_ peer: String) -> LibraryDeviceState { states[peer] ?? LibraryDeviceState() }
    func catalog(_ peer: String) -> LibraryCatalog? { states[peer]?.catalog }

    mutating func beginRefresh(_ peer: String) -> Int {
        var state = self.state(peer)
        state.generation += 1
        state.refreshing = true
        states[peer] = state
        return state.generation
    }

    /// A failed read keeps the previous catalog on screen. Returns false for a superseded read.
    @discardableResult
    mutating func finish(_ peer: String, generation: Int, result: Result<LibraryCatalog, LibraryReadFailure>) -> Bool {
        var state = self.state(peer)
        guard state.generation == generation else { return false }
        state.refreshing = false
        switch result {
        case .success(let catalog): state.catalog = catalog; state.failure = nil
        case .failure(let failure): state.failure = failure.message
        }
        states[peer] = state
        return true
    }
}

struct LibraryReadFailure: Error, Equatable, Sendable {
    let message: String
}
