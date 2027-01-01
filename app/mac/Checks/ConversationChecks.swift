#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func groupCreationCheck() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    let device = DeviceStore.preview()
    let window = ConversationWindowModel(application: device, kind: .workspace)
    window.split(.horizontal)
    let source = window.focused
    source.store.selectConversation(id: "sample-0")
    let project = ConversationProject(path: "project:synthetic", primaryFolder: "/tmp/group-workspace", nativeRuntimeId: nil,
        name: "Synthetic", folders: [], worktrees: [], latestActivityUnixMs: nil)
    let nativeID = "native:multi-folder"
    let nativePrimary = "/tmp/native-primary"
    var nativeProject = project
    nativeProject.path = nativeID
    nativeProject.primaryFolder = "/tmp/native-primary"
    nativeProject.nativeRuntimeId = "sample-instance"
    let nativeFolders = ["/tmp/native-primary", "/tmp/native-extra"]
    let workspace = WorkingDirectoryProject(project: nativeID, name: "Native workspace", canSelectProject: true, directories: nativeFolders)
    let folder = WorkingDirectoryProject(project: project.path, name: "Synthetic", canSelectProject: false, directories: ["/tmp/group-workspace"])
    var configuration = ConfigurationSnapshot(conversations: [], conversationGroups: [], conversationProjects: [project, nativeProject],
        workingDirectoryProjects: ["sample-instance": [workspace, folder], "sample-review": [folder]], showsArchived: false, historyFailures: [], gateways: [],
        runtimeInstances: device.runtimeInstances, runtimeTypes: device.runtimeTypes, modelTemplates: [],
        conversationBrowserLimits: device.directory.limits, outlinePresentation: .popover, linkedConversationOpening: .currentTab,
        usageDisplay: .used, contextUsageDisplay: .used, conversationBrowserPreferences: ConversationBrowser().preferences,
        statusLine: [], providerImportTypes: [], protocols: [], selectedRuntimeInstanceId: "sample-instance", runtimeAvailability: defaultRuntimeAvailability(device.runtimeInstances))
    device.applyList(configuration)
    window.tools.move(.composer, to: .docked(.bottom))
    let originalCount = window.tabCount
    window.createConversation(in: .runtime(runtimeId: "missing-synthetic-runtime"))
    precondition(window.focused === source && window.tabCount == originalCount, "不可用运行时不能覆盖当前会话或打开新标签")
    window.createConversation(in: .runtime(runtimeId: "sample-instance"))
    let draft = window.focused
    precondition(draft !== source && source.store.loadedConversationID == "sample-0" && draft.store.isUnsentConversation
                 && window.tabCount == originalCount + 1 && window.composerContext().nextTurnAgentID == "sample-instance")
    precondition(draft.store.loadedConversationID == draft.store.unsentContextID, "新建草稿与标签必须从第一次打开就使用同一个身份")
    let input = window.composer(for: draft)
    let attachment = MacExecutionContext.admitted.stateDirectory.appendingPathComponent("group-draft.txt")
    try! FileManager.default.createDirectory(at: attachment.deletingLastPathComponent(), withIntermediateDirectories: true)
    let bytes = Data("synthetic group attachment".utf8)
    try! bytes.write(to: attachment)
    defer { try? FileManager.default.removeItem(at: attachment) }
    input.fillIfEmpty("GROUP SHARED DRAFT", attachments: [attachment])
    window.createConversation(in: .runtime(runtimeId: "sample-review"))
    precondition(window.focused === draft && window.composerContext().nextTurnAgentID == "sample-review")
    window.createConversation(in: .project(path: project.path))
    precondition(draft.store.loadedConversationWorkingDirectory == "/tmp/group-workspace"
                 && window.composerContext().nextTurnAgentID == "sample-review", "项目应使用主目录并保留所选运行时")
    let id = draft.store.loadedConversationID
    window.createConversation(in: .runtime(runtimeId: "missing-synthetic-runtime"))
    precondition(window.focused === draft && window.tabCount == originalCount + 1 && draft.store.loadedConversationID == id
                 && window.composer(for: draft) === input && input.submission == "GROUP SHARED DRAFT"
                 && input.attachments == [attachment] && (try? Data(contentsOf: attachment)) == bytes)
    precondition(window.aggregated.composerProjectCatalog.ordered.count == 2)
    window.createConversation(in: .project(path: nativeID))
    let expected = NewConversationProject(key: nativeID, name: "Native workspace", runtimeID: "sample-instance", directories: nativeFolders)
    precondition(draft.store.unsentConversation?.creationProject == expected && draft.store.loadedConversationWorkingDirectory == "/tmp/native-primary"
                 && window.composerContext().nextTurnAgentID == "sample-instance" && window.composer(for: draft) === input)
    configuration.conversationProjects = [project]
    device.applyList(configuration)
    let hiddenSelection = window.composerProject(for: window.composerContext())
    let hiddenTargets = hiddenSelection.map { window.composerProjectTargets(for: $0, input: window.composerContext()) } ?? []
    precondition(hiddenTargets.first?.workspace.native == expected
                 && draft.store.creationProjectKey(for: "sample-instance") == nativeID,
                 "列表隐藏项目时，已经选中的原生工作区必须仍可发送")
    configuration.conversationProjects = [project, nativeProject]
    var viaDirectory = workspace
    viaDirectory.canSelectProject = false
    viaDirectory.directories = [nativePrimary]
    configuration.workingDirectoryProjects["sample-review"] = [folder, viaDirectory]
    device.applyList(configuration)
    let item = window.aggregated.composerProjectCatalog[.device(peerID: nil, key: nativeID)]!
    let shared = window.composerProjectTargets(for: item, input: window.composerContext())
    precondition(shared.count == 1 && shared.first?.workspace.native == expected,
                 "原生项目的额外根目录不能把同一主目录拆成两个执行位置")
    viaDirectory.directories = ["/tmp/different-primary"]
    configuration.workingDirectoryProjects["sample-review"] = [folder, viaDirectory]
    device.applyList(configuration)
    precondition(window.composerProjectTargets(for: item, input: window.composerContext()).count == 2,
                 "同一设备上不同的主目录必须保留为独立选项")
    let pathSelection = ComposerProjectSelection(id: .device(peerID: nil, key: nativePrimary), name: "Native workspace")
    draft.store.setUnsentProjectSelection(pathSelection, cwd: nativePrimary, native: nil)
    precondition(draft.store.creationProjectKey(for: "sample-instance") == nil, "文件夹路径不是项目键，不能被解析为项目")
    draft.store.setUnsentWorkingDirectory(nativePrimary)
    precondition(draft.store.creationProjectKey(for: "sample-instance") == nil, "显式指定的工作目录仍用于本次创建")
    window.selectTab(source.id)
    configuration.workingDirectoryProjects = [:]
    device.applyList(configuration)
    window.createConversation(in: .project(path: nativeID))
    let unresolved = window.composerContext()
    precondition(unresolved.tab !== source && window.tabCount == originalCount + 2
                 && unresolved.draftProject?.id == .device(peerID: nil, key: nativeID)
                 && unresolved.store.loadedConversationWorkingDirectory == nil && unresolved.inputIssue != nil,
                 "缺少原生项目的可用目录时保留项目和草稿，等待管理项目")
    print("PASS group creation: group actions open or retarget the selected tab, preserve its input and use the project’s primary folder")
    exit(0)
}
#endif
