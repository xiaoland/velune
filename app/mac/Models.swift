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
    var contentVersion: ContentVersion? = nil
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

struct RuntimeModelCatalog: Equatable, Sendable {
    var observation: VeluneBindings.RuntimeModelCatalog?
    var transportFailure: String?

    init(_ observation: VeluneBindings.RuntimeModelCatalog?, transportFailure: String? = nil) {
        self.observation = observation
        self.transportFailure = transportFailure
    }

    var planningObservation: VeluneBindings.RuntimeModelCatalog? {
        transportFailure == nil ? observation : retainRuntimeModelObservation(observation: observation)
    }
    var models: [RuntimeModel]? { observation?.lastGood?.models }
    var isLoading: Bool { transportFailure == nil && observation?.attempt != nil }
    var failure: String? {
        transportFailure ?? observation?.failure.map { L10n.diagnostic($0.cause.message) }
    }
    var staleNote: String? {
        guard let known = observation?.lastGood else { return nil }
        if let failure {
            let time = Date(timeIntervalSince1970: Double(known.observedAtMs) / 1000).formatted(date: .abbreviated, time: .shortened)
            return L10n.text("{0}：{1}", L10n.text("上次更新于 {0}，刷新失败", time), failure)
        }
        return !known.fresh && !isLoading ? L10n.text("显示上次读取的模型") : nil
    }
    var caption: String? {
        if isLoading { return L10n.text("正在读取代理的模型…") }
        if let staleNote { return staleNote }
        if let failure { return L10n.text("无法读取代理的模型：{value}", failure) }
        guard let models else { return L10n.text("尚未读取模型目录") }
        return models.isEmpty ? L10n.text("代理未提供可选模型。") : nil
    }

    static let unread = Self(nil)
    static func preview(_ models: [RuntimeModel]) -> Self {
        Self(.init(lastGood: .init(models: models, observedAtMs: 0, fresh: true)))
    }
#if VELUNE_DEV_CHECKS
    static let loading = Self(.init(attempt: 1))
    static func ready(_ models: [RuntimeModel]) -> Self { preview(models) }
    static func refreshing(_ models: [RuntimeModel]) -> Self {
        Self(.init(attempt: 1, lastGood: .init(models: models, observedAtMs: 0, fresh: false)))
    }
    static func failed(_ message: String) -> Self {
        Self(.init(failure: .init(cause: .init(message: message, code: "unavailable", phase: "application", currentRevision: nil, failureClass: .unavailable), atMs: 1)))
    }
    static func refreshFailed(_ message: String, _ models: [RuntimeModel]) -> Self {
        Self(.init(lastGood: .init(models: models, observedAtMs: 0, fresh: false), failure: .init(cause: .init(message: message, code: "unavailable", phase: "application", currentRevision: nil, failureClass: .unavailable), atMs: 1)))
    }
#endif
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

extension NextTurn {
    var effortObservationCaption: String? {
        if let level = previousEffortUnavailable {
            return L10n.text("新模型不支持上次的推理强度 {value}，已改用模型默认值", level)
        }
        if chosenEffortUnavailable, let level = choice.effort {
            return L10n.text("此模型不支持所选推理强度 {value}，请重新选择或沿用默认值", level)
        }
        switch effortStatus(observation: effortObservation) {
        case .unread: return L10n.text("尚未确认可选推理强度")
        case .retained: return L10n.text("显示上次读取的推理强度")
        case .failed:
            return L10n.text("无法读取推理强度：{value}", L10n.diagnostic(effortObservation?.failure?.cause.message ?? ""))
        case .empty: return L10n.text("此模型暂无可选推理档位")
        case .ready: return nil
        }
    }

}
