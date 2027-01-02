#if DEBUG
import SwiftUI
import Combine

struct PreviewWorkspace: View {
    @StateObject private var controller = PreviewData.controller()
    var body: some View {
        WorkspaceShell(controller: controller, windowStore: controller.windowStore, lists: controller.lists)
            .task {
                let work = await ProblemStore.shared.begin()
                ProblemStore.shared.record("无法启动 Pi：主机上的辅助程序不存在。\n路径：/sample/tools/pi\n操作：读取历史", source: "读取会话历史", context: "开发 Mac · Pi", work: work)
            }
    }
}

struct SideChatListPreview: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> WorkspaceViewController {
        let controller = PreviewData.controller()
        let browser = controller.lists.browsers.first!
        // The side-chat check exercises a fork inside one project group.
        // A pinned parent would be projected into a separate section.
        browser.conversations[0].pinned = false
        browser.conversations[3].conversation.forkParentId = "sample"
        browser.conversations[3].conversation.title = .native("检查分栏布局")
        browser.conversations[2].conversation.title = .native("多窗口草稿恢复")
        let chats = ["sample", "sample-2"].enumerated().map { index, id in
            SideChatActivity(parentConversationId: id, sideChatId: "preview-side-\(index)",
                             choice: .init(), runtimeId: "sample", unread: index == 1,
                             firstQuestion: index == 0 ? "如何切换到分栏？" : "多个窗口会共享草稿吗？")
        }
        browser.apply(.init(sideChats: chats, sessions: [], finished: [], cursor: 0))
        PreviewData.validateSidebar(controller, browser: browser, chats: chats)
        Task {
            await PreviewData.validateSessionInfo()
            await PreviewData.validateProblemJournal()
        }
        if ProcessInfo.processInfo.arguments.contains("--preview-composer") {
            PreviewData.validateComposerInterface(controller)
        }
        if ProcessInfo.processInfo.arguments.contains("--preview-library") {
            controller.windowStore.directory.state = DeviceSettingsPreview.serviceState
            controller.settingsDestination = .settings
        }
        return WorkspaceViewController(controller: controller)
    }

    func updateUIViewController(_ uiViewController: WorkspaceViewController, context: Context) {}
}

@MainActor
enum PreviewData {
    static func controller() -> WorkspaceController {
        let windowStore = WindowStore(route: WindowRoute(id: "preview", peer: "preview"), directory: DeviceDirectory())
        let browser = ConversationBrowserModel(client: windowStore.client, peer: "preview")
        browser.conversations = rows; browser.runtimes = runtimes; browser.projects = projects; browser.loaded = true
        browser.harnesses = harnesses; browser.workingDirectoryProjects = workingDirectoryProjects
        browser.groups = [ConversationGroup(key: .project(path: "/sample/velune"), name: "Velune", total: UInt32(rows.count), loaded: UInt32(rows.count), latestActivityUnixMs: nil, collapsed: false)]
        browser.preferences = ConversationBrowserPreferences(grouping: .project, runtimeId: nil, project: .all, groupSort: .activity)
        let sample = ConversationTarget(rows[0], peer: "preview")
        windowStore.installPreview(model(), for: sample)
        for row in rows.dropFirst() {
            windowStore.installPreview(model(id: row.conversation.id, title: row.conversation.title.displayText()), for: ConversationTarget(row, peer: "preview"))
        }
        let draftTarget = ConversationTarget(peer: "preview", runtime: "sample", cwd: "/sample/velune")
        windowStore.installPreview(draft(), for: draftTarget)
        windowStore.mutate { $0 = WorkspaceLayout(showing: sample) }
        return WorkspaceController(windowStore: windowStore, preview: browser)
    }
    static let runtimes: [RuntimeInstance] = [
        .init(enabled: true, id: "sample", name: "Codex", typeId: .codex166, gatewayId: "", settings: [:]),
        .init(enabled: true, id: "claude", name: "Claude Code", typeId: .claudeCode, gatewayId: "", settings: [:])
    ]
    static let projects: [ConversationProject] = [
        .init(path: "/sample/velune", primaryFolder: "/sample/velune", nativeRuntimeId: nil, name: "Velune", folders: [], worktrees: [], latestActivityUnixMs: nil),
        .init(path: "/sample/website", primaryFolder: "/sample/website", nativeRuntimeId: nil, name: "Website", folders: [], worktrees: [], latestActivityUnixMs: nil)
    ]
    static let harnesses: [HarnessChoice] = [
        .init(id: "sample", name: "Codex", enabled: true, environment: "被控设备本机"),
        .init(id: "claude", name: "Claude Code", enabled: true, environment: "开发服务器")
    ]
    static let workingDirectoryProjects: [String: [WorkingDirectoryProject]] = [
        "sample": [.init(project: "/sample/velune", name: "Velune", canSelectProject: false, directories: ["/sample/velune"])],
        "claude": [.init(project: "/sample/website", name: "Website", canSelectProject: false, directories: ["/sample/website"])]
    ]
    static let models: [RuntimeModel] = [.init(selection: .managed(modelRecordKey: "preview-model"), name: "GPT-5", reasoningEfforts: [])]
    static var rows: [ListedConversation] {
        ["iPad 控制端", "改进会话搜索与项目导航，让历史任务更容易找回", "梳理多窗口下的草稿恢复", "检查 Markdown 表格与代码阅读", "代理协作：复核本轮改动"].enumerated().map { index, title in
            .init(conversation: .init(id: index == 0 ? "sample" : "sample-\(index)", title: .native(title),
                updatedAtUnixMs: Int64(Date().timeIntervalSince1970 * 1000) - Int64(index * 3600000), createdAtUnixMs: nil,
                runtimeId: "sample", cwd: "/sample/velune", canRename: false, canDelete: false, parentConversationId: nil, nativeReadState: nil, initiator: .human),
                nativeId: "sample-\(index)", agentsUri: nil, pinned: index == 0, unread: index == 1 || index == 4,
                archived: false, project: "/sample/velune", status: index == 1 || index == 4 ? .unread : .read, moved: false, failed: false, group: .project(path: "/sample/velune"))
        }
    }
    static func draft() -> ConversationModel {
        let model = ConversationModel(client: RemoteClient(), target: .init(peer: "preview", runtime: "sample", cwd: "/sample/velune"))
        model.loading = false; model.composer.catalog.installPreview(models, for: model.composer.catalogTarget)
        return model
    }

    static func model(id: String = "sample", title: String = "iPad 控制端") -> ConversationModel {
        let model = ConversationModel(client: RemoteClient(), target: .init(peer: "preview", runtime: "sample", cwd: nil))
        let user = DeliveredMessage(stamp: 1, completed: true, id: "user", role: .user, timestampUnixMs: nil, blocks: [.text(text: "帮我检查 iPad 控制端的构建结果。")])
        var assistant = DeliveredMessage(stamp: 2, completed: true, id: "assistant", role: .assistant, timestampUnixMs: nil, blocks: [
            .tool(toolId: "build", title: "检查构建", state: .completed, output: .inline(text: "Build succeeded"), linkedConversationId: nil),
            .text(text: "构建完成。**iPad 和 iPhone 使用同一份应用。**\n\n| 项目 | 状态 |\n| --- | --- |\n| 原生界面 | 已接入 |\n| 远程会话 | 使用共享核心 |\n\n```swift\nNavigationSplitView {\n    ConversationList()\n} detail: {\n    ConversationView()\n}\n```\n\n可以继续检查设备配对与会话操作。")])
        if ProcessInfo.processInfo.arguments.contains("--long") {
            assistant.blocks.append(.text(text: (1...24).map { "### 检查项 \($0)\n\n这是用于验证阅读历史时不跳到底部的合成段落。" }.joined(separator: "\n\n") + "\n\n```swift\nlet unfinished = true"))
        }
        let turn = TranscriptTurn(id: "turn", userMessageId: user.id, segments: [TranscriptSegment(id: "turn", workMessageIds: [assistant.id], workSteps: [], workStatus: [], live: nil, reply: (assistant.id as String?).map { TranscriptBlockRange(id: "reply:" + $0, messageId: $0, start: 1, end: UInt32.max) }, isRunning: false, showsTurnDetails: true)], durationMs: 2400, isRunning: false, canFork: false, settings: nil, usage: nil)
        var snapshot = DeliveredSnapshot(cursor: .init(generation: 1, sequence: 1), base: nil, messageIds: [user.id, assistant.id], messages: [user, assistant],
            conversation: .init(id: id, title: .native(title), updatedAtUnixMs: nil, createdAtUnixMs: nil, runtimeId: "sample", cwd: "/sample/velune", canRename: false, canDelete: false, parentConversationId: nil, nativeReadState: nil, initiator: .human),
            contextRuntimeId: "sample", resourceId: nil, modelRecordKey: nil, runState: .idle, transcriptTurns: [turn], usage: ConversationUsage(endedTurns: 1, unrecordedTurns: 1),
            transcriptItems: [.message(id: "user", messageId: user.id), .work(turnId: turn.id, segmentId: turn.id), .message(id: "reply:assistant", messageId: assistant.id)],
            transcriptOutline: [.init(id: "user", messageId: "user")], transcriptMessageIdentities: [], messageIdentityConfirmations: [], pendingInteractions: [],
            actions: .init(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true),
            followUp: .init(queue: [], paused: nil, waiting: nil, canStopSubAgents: false, canQueue: false, canSteer: false, canResume: false, canCompact: false, isCompacting: false, editable: [], canFork: false), subAgents: [.init(conversationId: "preview-child", title: "检查构建结果", failed: false)], collaborators: [.init(conversationId: "preview-peer", title: "复核 iPad 布局", runtimeName: "Claude Code", contacted: true, contactedBy: true)])
        if ProcessInfo.processInfo.arguments.contains("--preview-composer") { snapshot.followUp.canCompact = true }
        model.merge(snapshot)
        model.loading = false
        model.composer.catalog.installPreview(models, for: model.composer.catalogTarget)
        if id == "sample" {
            validateTranscript(model, snapshot: snapshot, user: user, assistant: assistant, turn: turn)
            validateDraftSync()
            validateOutgoing(snapshot: snapshot)
            validateInteractionReplies(snapshot: snapshot)
            let draft = validateExecution(model, snapshot: snapshot)
            validateWindow(draft)
            print("PASS iOS preview: delta retention and deletion, delayed transcript payloads, paged transcript delivery, work/reply split, agent selection and project restoration, window restoration, one-device window migration, pane grid and tab navigation")
        }
        return model
    }
}

extension MarkdownLabSample {
    // 30 message-sized cells, each with 10 top-level blocks. The list items,
    // quote paragraphs and table rows also exercise nested layout.
    static let messages = (1...30).map { number in
        let longParagraph = String(repeating: "在窄窗口里，中文标点、英文短语和较长的符号序列共享同一阅读栏，换行后应能连续阅读。", count: number.isMultiple(of: 5) ? 14 : 3)
        return """
        ## \(number) 号采样记录

        这段包含 **粗体**、*斜体*、~~更正~~、`inlineCode()` 和 [链接示例](https://example.com/)。看**「中文边界」**是否如预期。

        > 引用的第一段包含 `latency`。
        >
        > 第二段用于观察引用的缩进和段落间距。

        - 无序列表条目
          - 嵌套条目与 **行内样式**
        - 另一条较长说明，用来观察缩窄窗口后换行是否仍与正文对齐。

        1. 记录初始布局。
        2. 比较反向滚动。

        - [x] 已完成的检查
        - [ ] 尚待核对的检查

        ```swift
        let sample = "测量窗口布局、文字选择与阅读轨迹"
        let widthProbe = "abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz_0123456789"
        print(sample, widthProbe)
        ```

        | 场景 | 次数 | 延迟 | 内容 |
        | :--- | ---: | :---: | :--- |
        | 窄屏 | 12 | 7 ms | 扩展列用于测试横向滚动。abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz |
        | 横屏 | 30 | 5 ms | **采样**支持 `inlineCode()` |

        ![六根蓝色柱的采样图](\(imageURL))

        \(longParagraph)
        """
    }
}
#endif
