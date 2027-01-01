import Foundation
import VeluneBindings

struct ProjectFolders: Sendable {
    let path: String
    let parent: String?
    let children: [String]
}

extension DeviceStore {
    func readProjectSuggestions() async throws -> [ProjectSuggestion] {
        try await projectRequest { transport in
            try transport.withProjectEditor { editor in
                guard case .suggestions(let suggestions) = try editor.manageProjectLibrary(operation: .readSuggestions) else {
                    throw TransportError.unavailable
                }
                return suggestions
            }
        }
    }

    func readProjectLibrary() async throws -> ProjectLibrary {
        try await projectRequest { transport in
            try transport.withProjectEditor { editor in
                guard case .library(let snapshot, _) = try editor.manageProjectLibrary(operation: .read) else {
                    throw TransportError.unavailable
                }
                return snapshot
            }
        }
    }

    func projectChanges(merging state: String? = nil) async throws -> (state: String, changed: Bool) {
        let (state, changed, listing) = try await projectRequest { transport in
            try transport.withProjectEditor { editor in
                let operation: ProjectLibraryOperation = state.map { .mergeChanges(state: $0) } ?? .readChanges
                guard case .changes(let result, let changed) = try editor.manageProjectLibrary(operation: operation) else {
                    throw TransportError.unavailable
                }
                return (result, changed, changed ? try? editor.list() : nil)
            }
        }
        if changed {
            if let listing { applyList(listing) } else { refreshConversations() }
        }
        return (state, changed)
    }

    func moveConversationsToProject(_ conversations: [Conversation], selection: ProjectOverride?) async throws {
        guard !conversations.isEmpty else { return }
        let host = peerID ?? DeviceHub.shared?.state?.deviceId ?? "local"
        let sessions = conversations.map {
            ProjectSessionAddress(hostId: host, runtimeId: $0.runtimeID, conversationId: $0.id)
        }
        try await applySessionEdit { editor in
            guard case .library(let library, _) = try editor.manageProjectLibrary(operation: .read) else {
                throw TransportError.unavailable
            }
            return .moveSessions(revision: library.revision, sessions: sessions, selection: selection)
        }
    }

    func saveConversationOrder(_ operation: ProjectLibraryOperation) async throws {
        try await applySessionEdit { _ in operation }
    }

    private func applySessionEdit(_ build: @escaping (VeluneApplication) throws -> ProjectLibraryOperation) async throws {
        let hub = DeviceHub.shared
        let local = hub?.localStore ?? self
        let listing = try await local.projectRequest { transport in
            try transport.withProjectEditor { editor in
                guard case .library = try editor.manageProjectLibrary(operation: build(editor)) else {
                    throw TransportError.unavailable
                }
                return try? editor.list()
            }
        }
        if let listing { local.applyList(listing) } else { local.refreshConversations() }
        hub?.projectLibrarySync.localChanged()
    }

    func browseProjectFolders(environmentID: String, path: String?) async throws -> ProjectFolders {
        try await projectRequest { transport in
            try transport.withProjectEditor { editor in
                let operation = ProjectLibraryOperation.browseFolders(environmentId: environmentID, path: path)
                guard case .folders(let path, let parent, let children) = try editor.manageProjectLibrary(operation: operation) else {
                    throw TransportError.unavailable
                }
                return ProjectFolders(path: path, parent: parent, children: children)
            }
        }
    }

    func confirmProjectLocation(_ input: ProjectLocationInput) async throws -> ConfirmedProjectLocation {
        try await projectRequest { transport in
            try transport.withProjectEditor { editor in
                guard case .confirmedLocation(let location) = try editor.manageProjectLibrary(operation: .confirmLocation(input: input)) else {
                    throw TransportError.unavailable
                }
                return location
            }
        }
    }

    func editProjectLibrary(_ edit: ProjectLibraryEdit, revision: UInt64) async throws -> (ProjectLibrary, String?) {
        let (snapshot, selected, listing) = try await projectRequest { transport in
            try transport.withProjectEditor { editor in
                guard case .library(let snapshot, let selected) = try editor.manageProjectLibrary(operation: .edit(revision: revision, edit: edit)) else {
                    throw TransportError.unavailable
                }
                // The edit is already durable. A failed refresh must not invite a duplicate creation.
                return (snapshot, selected, try? editor.list())
            }
        }
        if let listing { applyList(listing) } else { refreshConversations() }
        if DeviceHub.shared?.localStore === self { DeviceHub.shared?.projectLibrarySync.localChanged() }
        return (snapshot, selected)
    }

    private func projectRequest<Value: Sendable>(
        _ operation: @escaping (Transport) throws -> Value
    ) async throws -> Value {
        try await withCheckedThrowingContinuation { continuation in
            runRequest(operation) { continuation.resume(with: $0) }
        }
    }
}
