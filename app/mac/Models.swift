import Foundation
import VeluneBindings
import VeluneTranscriptModel

struct NewConversationProject: Codable, Sendable, Equatable {
    var key: String
    var name: String
    var runtimeID: String
    var directories: [String]
}

enum ComposerProjectID: Codable, Sendable, Hashable {
    case device(peerID: String?, key: String)
}

struct ComposerProjectSelection: Codable, Sendable, Equatable {
    let id: ComposerProjectID
    let name: String
}

struct Conversation: Codable, Sendable, Identifiable, Equatable {
    let id: String
    var title: String
    var updatedAtUnixMs: Int64?
    var createdAtUnixMs: Int64? = nil
    var runtimeID: String
    var cwd: String?
    var creationProject: NewConversationProject? = nil
    var selectedProject: ComposerProjectSelection? = nil
    var explicitWorkingDirectory: Bool? = nil
    var temporaryWorkingDirectory: Bool? = nil
    var canRename = true
    var canDelete = true
    var parentConversationID: String? = nil
    var nativeReadState: NativeReadState? = nil
    var forkParentID: String? = nil
    var initiator: ConversationInitiator? = nil
    var nativeID = ""
    var resolvedNativeID: String {
        if !nativeID.isEmpty { return nativeID }
        let prefix = "\(runtimeID):"
        let local = localConversation(conversationId: id)
        guard id.hasPrefix(prefix), local != .draft, local != .sideChat else { return "" }
        let native = String(id.dropFirst(prefix.count))
        return native == "draft" ? "" : native
    }
    var agentsURI: String? = nil
    var agentURIUnavailable: AgentUriUnavailableReason? = nil
    var positions: ConversationPositions? = nil
    var pinned = false
    var unread = false
    var status: ConversationActivityStatus = .read
    var archived = false
    var project: String? = nil
    var worktreeLabel: String? = nil
    var worktreeBranch: String? = nil
    var moved = false
    var failed = false
    var group: ConversationGroupKey? = nil
    /// Every host group that emitted this conversation in the page revision backing a local projection.
    var sourceGroups: [ConversationGroupKey] = []
    static func hasNumberedTitleSuffix(_ title: String) -> Bool {
        title.range(of: #" \([0-9]+\)$"#, options: .regularExpression) != nil
    }
    enum CodingKeys: String, CodingKey {
        case id, title, updatedAtUnixMs, createdAtUnixMs, cwd, creationProject, selectedProject, explicitWorkingDirectory, temporaryWorkingDirectory, canRename, canDelete
        case runtimeID = "runtimeId"
        case parentConversationID = "parentConversationId"
        case forkParentID = "forkParentId"
        case initiator
    }
    func organized(like listed: Conversation) -> Conversation {
        var value = self
        value.nativeID = listed.nativeID.isEmpty ? resolvedNativeID : listed.nativeID
        value.positions = listed.positions
        value.pinned = listed.pinned; value.unread = listed.unread; value.status = listed.status; value.archived = listed.archived
        value.forkParentID = listed.forkParentID ?? forkParentID
        value.initiator = listed.initiator ?? initiator
        value.project = listed.project; value.moved = listed.moved; value.failed = listed.failed; value.group = listed.group
        value.sourceGroups = listed.sourceGroups
        value.worktreeLabel = listed.worktreeLabel
        value.worktreeBranch = listed.worktreeBranch
        return value
    }
}


func createdDescending(_ lhs: Conversation, _ rhs: Conversation, tie: (String, String)? = nil) -> Bool {
    switch (lhs.createdAtUnixMs, rhs.createdAtUnixMs) {
    case let (left?, right?) where left != right: return left > right
    case (.some, .none): return true
    case (.none, .some): return false
    default:
        if lhs.id != rhs.id { return lhs.id < rhs.id }
        if let tie, tie.0 != tie.1 { return tie.0 < tie.1 }
        return false
    }
}

struct ConversationSnapshot: Codable, Sendable, Equatable {
    var cursor: TranscriptCursor? = nil
    var olderCursor: String? = nil
    var conversation: Conversation
    var contextRuntimeID: String
    var modelRecordKey: String?
    var runState: RunState
    var stopTarget: String? = nil
    var messages: [DeliveredMessage]
    var transcriptTurns: [TranscriptTurn] = []
    var usage = ConversationUsage()
    var transcriptItems: [TranscriptItem] = []
    var transcriptOutline: [TranscriptOutlineEntry] = []
    var transcriptMessageIdentities: [TranscriptMessageIdentity] = []
    var messageIdentityConfirmations: [MessageIdentityConfirmation] = []
    var pendingInteractions: [RuntimeInteraction] = []
    var actions: ConversationActions
    var followUp = FollowUp()
    var subAgents: [SubAgent] = []
    var collaborators: [Collaborator] = []
    enum CodingKeys: String, CodingKey { case conversation, runState, stopTarget, messages, transcriptTurns, usage, transcriptItems, transcriptOutline, transcriptMessageIdentities, messageIdentityConfirmations, pendingInteractions, actions; case modelRecordKey = "modelRecordKey", contextRuntimeID = "contextRuntimeId" }
}

extension ConversationSnapshot: TranscriptSource {
    var editableMessageIDs: Set<String> { Set(followUp.editable.map(\.messageId)) }
}

enum RuntimeModelCatalog: Equatable, Sendable {
    case loading
    case failed(String)
    case ready([RuntimeModel])
    case refreshing([RuntimeModel])
    case refreshFailed(String, [RuntimeModel])
    /// The last list the host read; its latest refresh failed. The line says so.
    case stale([RuntimeModel], String)

    var composerCatalog: ComposerCatalog {
        switch self {
        case .loading: .loading(retained: nil)
        case .failed: .failed(retained: nil)
        case .ready(let models): .ready(models: models)
        case .stale(let models, _): .failed(retained: models)
        case .refreshing(let models): .loading(retained: models)
        case .refreshFailed(_, let models): .failed(retained: models)
        }
    }

    var models: [RuntimeModel]? {
        switch self {
        case .ready(let models), .refreshing(let models), .refreshFailed(_, let models), .stale(let models, _): models
        case .loading, .failed: nil
        }
    }

    var isLoading: Bool {
        switch self { case .loading, .refreshing: true; default: false }
    }

    var failure: String? {
        switch self { case .failed(let detail), .refreshFailed(let detail, _): detail; default: nil }
    }

    /// Secondary information next to a usable list.
    var staleNote: String? {
        if case .stale(_, let note) = self { note } else { nil }
    }

    /// What the host's snapshot says: shared by every client, so every client shows the same.
    init(_ snapshot: VeluneBindings.RuntimeModelCatalog) {
        if snapshot.refreshing {
            self = .refreshing(snapshot.models)
        } else if let failure = snapshot.refreshFailure {
            if let at = snapshot.observedAtMs {
                let time = Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .abbreviated, time: .shortened)
                self = .stale(snapshot.models, L10n.text("上次更新于 {0}，刷新失败", time))
            } else {
                self = .refreshFailed(L10n.diagnostic(failure.message), snapshot.models)
            }
        } else {
            self = .ready(snapshot.models)
        }
    }
}

struct ProviderComposition: Sendable, Equatable {
    var executionBackend: ExecutionBackend = .http
    var requestProfile: RequestProfile = .native
    var authenticationSource: ProviderAuthenticationSource = .apiKey
    var quotaSource: ProviderQuotaSource = .none
    var subscriptionTemplate: ProviderTemplate? {
        providerSubscriptionTemplate(executionBackend: executionBackend, requestProfile: requestProfile, authenticationSource: authenticationSource, quotaSource: quotaSource)
    }
    var subscriptionName: String? { subscriptionTemplate.map { L10n.text($0.name) } }
    var signInHint: String? {
        switch authenticationSource {
        case .codexOAuth: return L10n.text("保存后在浏览器中登录一个 ChatGPT 账户。")
        case .claudeCli: return L10n.text("保存后由 Claude Code CLI 在浏览器中登录一个 Claude 账户。")
        case .none, .apiKey, .runtimeProvider, .antigravityCli, .devinCli: return nil
        }
    }
    var cliBinary: String? {
        get {
            switch executionBackend {
            case .http: nil
            case .claudeCli(let binary), .antigravityCli(let binary, _), .devinCli(let binary, _): binary
            }
        }
        set {
            guard let newValue else { return }
            switch executionBackend {
            case .http: break
            case .claudeCli: executionBackend = .claudeCli(binary: newValue)
            case .antigravityCli(_, let destination):
                executionBackend = .antigravityCli(binary: newValue, sshDestination: destination)
            case .devinCli(_, let destination):
                executionBackend = .devinCli(binary: newValue, sshDestination: destination)
            }
        }
    }
    var usesACPSubscription: Bool {
        switch executionBackend {
        case .antigravityCli, .devinCli: true
        case .http, .claudeCli: false
        }
    }
    var cliSSHDestination: String? {
        get {
            switch executionBackend {
            case .antigravityCli(_, let destination), .devinCli(_, let destination): destination
            case .http, .claudeCli: nil
            }
        }
        set {
            switch executionBackend {
            case .antigravityCli(let binary, _): executionBackend = .antigravityCli(binary: binary, sshDestination: newValue)
            case .devinCli(let binary, _): executionBackend = .devinCli(binary: binary, sshDestination: newValue)
            case .http, .claudeCli: break
            }
        }
    }
}

struct PendingAuthenticationPrompt: Sendable, Identifiable, Equatable {
    var id: String
    var kind: String
    var text: String
    var options: [SettingOption]?
}

struct CatalogModel: Identifiable, Sendable {
    var sourceProviderID: String
    var sourceProviderName: String
    var modelID: String
    var name: String
    var contextWindow: UInt32?
    var maxOutputTokens: UInt32?
    var reasoningLevels: [String]?
    var id: String { "\(sourceProviderID.count):\(sourceProviderID)\(modelID)" }
    var template: ModelTemplate {
        ModelTemplate(id: "", name: L10n.text("{0}（{1}，models.dev）", name, sourceProviderName), suggestedProviderModelId: modelID, nickname: name, contextWindow: contextWindow, maxOutputTokens: maxOutputTokens, reasoningLevels: reasoningLevels)
    }
}
