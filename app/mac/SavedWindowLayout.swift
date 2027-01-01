import Foundation
import VeluneBindings

struct SavedWindowDraft: Codable, Equatable {
    let target: Conversation
    let execution: WindowExecutionChoice?
}

struct SavedWindowLayout: Codable, Equatable {
    var schemaVersion = 1
    enum ExecutionDevice: Codable, Equatable {
        case local, remote(String)
        init(_ peerID: String?) { self = peerID.map(Self.remote) ?? .local }
    }
    struct SavedPane: Codable, Equatable {
        var tabs: [UUID]
        var selected: UUID
    }
    var layout: PaneLayout
    var panes: [UUID: SavedPane]
    var conversations: [UUID: String]
    var focused: UUID
    var tools: ToolWindowLayout
    var pinned: Bool
    var composer: SavedComposerDraft? = nil
    var composerWorkspace: SavedComposerWorkspace? = nil
    var artifacts: [UUID: ArtifactDocument]? = nil
    var unsentConversations: [String: Conversation]? = nil
    var creationTargets: [UUID: Conversation]? = nil
    var conversationDevices: [UUID: String]? = nil
    var conversationTitles: [UUID: String]? = nil
    var composerByDevice: [String: SavedComposerDraft]? = nil
    var composerWorkspaceByDevice: [String: SavedComposerWorkspace]? = nil
    var windowKind: ConversationWindowKind? = nil
    var windowDevice: ExecutionDevice? = nil
    var listIntent: WindowListIntent? = nil
    var executionChoice: WindowExecutionChoice? = nil
    var projectTargets: [SavedProjectExecutionTarget]? = nil
    var creationChoices: [UUID: WindowExecutionChoice]? = nil
    var drafts: [UUID: SavedWindowDraft]? = nil
    var namedWindow: NamedWorkspaceWindow? = nil
    var windowFrame: ToolFrame? = nil

    private enum CodingKeys: String, CodingKey {
        case schemaVersion, layout, panes, conversations, focused, tools, pinned, composer, composerWorkspace, artifacts, unsentConversations, creationTargets, conversationDevices, conversationTitles, composerByDevice, composerWorkspaceByDevice, windowKind, windowDevice, listIntent
        case executionChoice, projectTargets, creationChoices, namedWindow, windowFrame
        case drafts = "windowDrafts"
    }

    init(schemaVersion: Int = 1, layout: PaneLayout, panes: [UUID: SavedPane], conversations: [UUID: String], focused: UUID, tools: ToolWindowLayout, pinned: Bool, composer: SavedComposerDraft? = nil, composerWorkspace: SavedComposerWorkspace? = nil, artifacts: [UUID: ArtifactDocument]? = nil, unsentConversations: [String: Conversation]? = nil, creationTargets: [UUID: Conversation]? = nil, conversationDevices: [UUID: String]? = nil, conversationTitles: [UUID: String]? = nil, composerByDevice: [String: SavedComposerDraft]? = nil, composerWorkspaceByDevice: [String: SavedComposerWorkspace]? = nil, windowKind: ConversationWindowKind? = nil, windowDevice: ExecutionDevice? = nil, listIntent: WindowListIntent? = nil) {
        self.schemaVersion = schemaVersion
        self.layout = layout
        self.panes = panes
        self.conversations = conversations
        self.focused = focused
        self.tools = tools
        self.pinned = pinned
        self.composer = composer
        self.composerWorkspace = composerWorkspace
        self.artifacts = artifacts
        self.unsentConversations = unsentConversations
        self.creationTargets = creationTargets
        self.conversationDevices = conversationDevices
        self.conversationTitles = conversationTitles
        self.composerByDevice = composerByDevice
        self.composerWorkspaceByDevice = composerWorkspaceByDevice
        self.windowKind = windowKind
        self.windowDevice = windowDevice
        self.listIntent = listIntent
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        schemaVersion = values.contains(.schemaVersion) ? try values.decode(Int.self, forKey: .schemaVersion) : 0
        layout = try values.decode(PaneLayout.self, forKey: .layout)
        panes = try values.decode([UUID: SavedPane].self, forKey: .panes)
        conversations = try values.decode([UUID: String].self, forKey: .conversations)
        focused = try values.decode(UUID.self, forKey: .focused)
        tools = try values.decode(ToolWindowLayout.self, forKey: .tools)
        pinned = try values.decode(Bool.self, forKey: .pinned)
        composer = try values.decodeIfPresent(SavedComposerDraft.self, forKey: .composer)
        composerWorkspace = try values.decodeIfPresent(SavedComposerWorkspace.self, forKey: .composerWorkspace)
        artifacts = try values.decodeIfPresent([UUID: ArtifactDocument].self, forKey: .artifacts)
        unsentConversations = try values.decodeIfPresent([String: Conversation].self, forKey: .unsentConversations)
        creationTargets = try values.decodeIfPresent([UUID: Conversation].self, forKey: .creationTargets)
        conversationDevices = try values.decodeIfPresent([UUID: String].self, forKey: .conversationDevices)
        conversationTitles = try values.decodeIfPresent([UUID: String].self, forKey: .conversationTitles)
        composerByDevice = try values.decodeIfPresent([String: SavedComposerDraft].self, forKey: .composerByDevice)
        composerWorkspaceByDevice = try values.decodeIfPresent([String: SavedComposerWorkspace].self, forKey: .composerWorkspaceByDevice)
        windowKind = try values.decodeIfPresent(ConversationWindowKind.self, forKey: .windowKind)
        windowDevice = try values.decodeIfPresent(ExecutionDevice.self, forKey: .windowDevice)
        listIntent = try values.decodeIfPresent(WindowListIntent.self, forKey: .listIntent)
        executionChoice = try values.decodeIfPresent(WindowExecutionChoice.self, forKey: .executionChoice)
        projectTargets = try values.decodeIfPresent([SavedProjectExecutionTarget].self, forKey: .projectTargets)
        creationChoices = try values.decodeIfPresent([UUID: WindowExecutionChoice].self, forKey: .creationChoices)
        drafts = try values.decodeIfPresent([UUID: SavedWindowDraft].self, forKey: .drafts)
        namedWindow = try values.decodeIfPresent(NamedWorkspaceWindow.self, forKey: .namedWindow)
        windowFrame = try values.decodeIfPresent(ToolFrame.self, forKey: .windowFrame)
    }

    func migratingToAggregatedWorkspace() -> SavedWindowLayout {
        var layout = self
        if layout.windowKind != .single, case .remote(let peer)? = layout.windowDevice {
            var devices = layout.conversationDevices ?? [:]
            for tab in layout.panes.values.flatMap(\.tabs) where layout.artifacts?[tab] == nil && devices[tab] == nil {
                devices[tab] = peer
            }
            layout.conversationDevices = devices
            if let composer = layout.composer {
                var composers = layout.composerByDevice ?? [:]
                if composers[peer] == nil { composers[peer] = composer }
                layout.composerByDevice = composers
                layout.composer = nil
            }
            if let workspace = layout.composerWorkspace {
                var workspaces = layout.composerWorkspaceByDevice ?? [:]
                if workspaces[peer] == nil { workspaces[peer] = workspace }
                layout.composerWorkspaceByDevice = workspaces
                layout.composerWorkspace = nil
            }
            layout.windowDevice = .local
        }
        return layout
    }

    static func decodeSaved(_ data: Data) throws -> SavedWindowLayout {
        let data = ToolWindowLayout.migratingFloatingTools(in: data) ?? data
        let layout = try JSONDecoder().decode(SavedWindowLayout.self, from: data)
        guard layout.schemaVersion == 0 || layout.schemaVersion == 1 else {
            throw NSError(domain: "VelunePersistence", code: 20, userInfo: [NSLocalizedDescriptionKey: L10n.text("窗口恢复点 schema 不受支持")])
        }
        guard layout.isWhole else {
            throw NSError(domain: "VelunePersistence", code: 23, userInfo: [NSLocalizedDescriptionKey: L10n.text("恢复点布局不完整")])
        }
        return layout
    }

    var isWhole: Bool {
        let paneIDs = layout.paneIDs
        let tabIDs = paneIDs.flatMap { panes[$0]?.tabs ?? [] }
        return Set(paneIDs).count == paneIDs.count && paneIDs.contains(focused)
            && paneIDs.allSatisfy { panes[$0].map { !$0.tabs.isEmpty && $0.tabs.contains($0.selected) } ?? false }
            && Set(tabIDs).count == tabIDs.count
    }
}
