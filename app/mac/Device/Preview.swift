import Foundation
import VeluneBindings

@MainActor struct DevicePreview {
    let gateway: GatewaySummary
    let protocols: [ProtocolDescriptor]
    let runtimeTypes: [RuntimeTypeDescriptor]
    let runtimeInstances: [RuntimeInstance]
    private(set) var rows: [Conversation] = []
    private(set) var snapshots: [String: ConversationSnapshot] = [:]

    init(arguments: [String] = CommandLine.arguments) {
        let primary = ProviderModel(recordKey: "sample-model", providerModelId: "external-example", nickname: L10n.text("通用模型"), contextWindow: 8192, maxOutputTokens: 4096)
        let models: [ProviderModel] = {
            #if VELUNE_DEV_CHECKS
            if arguments.contains("--experience-window-lifecycle-only") {
                return [primary, ProviderModel(recordKey: "review-m2", providerModelId: "review-second", nickname: "Review M2",
                                               contextWindow: 8192, maxOutputTokens: 4096)]
            }
            #endif
            return [primary]
        }()
        let provider = ProviderDraft(
            id: "sample-provider", name: L10n.text("示例 AI 服务"), protocol: .chatCompletions,
            endpoint: "https://example.invalid/v1", executionBackend: .http, requestProfile: .native,
            authenticationSource: .apiKey, quotaSource: .none,
            models: models,
            quotaLimits: [], codexClientVersion: nil
        )
        gateway = GatewaySummary(id: "default", name: L10n.text("默认网关"), providers: [ProviderSummary(previewOf: provider)], routes: [])
        protocols = [ProtocolDescriptor(id: .chatCompletions, name: "OpenAI Chat Completions v1", supported: true), ProtocolDescriptor(id: .responses, name: "OpenAI Responses v1", supported: true), ProtocolDescriptor(id: .messages, name: "Anthropic Messages v1", supported: true), ProtocolDescriptor(id: .gemini, name: "Gemini GenerateContent", supported: true)]
        runtimeTypes = [RuntimeTypeDescriptor(id: .pi, familyId: "sample", compatibleVersions: "", canRenameConversations: true, canDeleteConversations: true, canSideChat: true, launchOptions: false, agentInfo: false, sessionOptions: false, nativeAccountQuota: false, runtimeAuthentication: false, remoteResources: false, supportedProtocols: [.chatCompletions, .responses, .messages, .gemini], supportedProviderProtocols: [.chatCompletions, .responses, .messages, .gemini], name: L10n.text("示例代理"), fields: [], permissionModes: [])]
        runtimeInstances = [RuntimeInstance(id: "sample-instance", name: L10n.text("示例代理"), typeId: .pi, gatewayId: gateway.id, settings: [:]), RuntimeInstance(id: "sample-review", name: L10n.text("另一个代理"), typeId: .pi, gatewayId: gateway.id, settings: [:])]
        let topics = ["让设置页更安静", "整理一段代码", "下一步的项目计划"]
        let pairs = [
            ["我想让设置页面更简单，先帮我梳理一下。", "# 一次清晰的工作循环\n\n先整理任务，再执行。\n\n- [x] 读取上下文\n- [ ] 完成修改\n\n> 每一步都保留可以复核的结果。\n\n| 内容 | 状态 |\n| --- | --- |\n| 会话 | 可继续 |\n| 工具 | 已完成 |\n\n正文支持**强调**、[链接](https://example.invalid)和 `inline code`。", "代理应该放哪里？", "工具栏显示当前代理，详细配置放进系统设置窗口里。会话页面保留对话与模型选择，让注意力留在正在做的工作上。"],
            ["这个读取配置的函数可以再清晰一点吗？", "先把输入校验放在函数边界，主体就能直接表达意图。\n\n```rust\nfn load(path: &Path) -> Result<Config> {\n    let source = fs::read_to_string(path)?;\n    let config: Config = toml::from_str(&source)?;\n    config.validate()?;\n    Ok(config)\n}\n```", "还需要抽一个新的层吗？", "目前不需要。等第二个调用方出现不同的读取需求，再决定是否有值得共享的边界。"],
            ["帮我把接下来的工作排一下。", "先完成可用的会话界面，再检查配置是否真正驱动代理。最后用一个短任务验证发送、停止和会话切换。", "先从哪个环节开始？", "从会话开始：打开旧会话、发送消息、检查回复，再新建一个会话。这个路径会暴露最直接的体验问题。"]
        ]
        for index in topics.indices {
            var conversation = Conversation(id: "sample-\(index)", title: topics[index], updatedAtUnixMs: Int64(Date().timeIntervalSince1970 * 1000) - Int64(index * 86_400_000), createdAtUnixMs: Int64(Date().timeIntervalSince1970 * 1000) - Int64((index + 3) * 86_400_000), runtimeID: runtimeInstances[index == 2 ? 1 : 0].id, cwd: index == 0 ? "/Users/example/Projects/Velune" : index == 1 ? "/Users/example/Projects/Sample" : nil)
            conversation.initiator = .human
            var history = pairs[index].enumerated().map { DeliveredMessage(id: "sample-\(index)-\($0.offset)", role: $0.offset.isMultiple(of: 2) ? .user : .assistant, blocks: [.text(text: $0.element)]) }
            history[1].blocks.insert(.reasoning(summary: "先确认上下文", text: .inline(text: "再选择最小的修改范围。")), at: 0)
            history[1].blocks.append(.tool(toolId: "sample-tool-\(index)", title: index == 1 ? "检查项目代码" : "读取工作上下文", state: .completed, output: .inline(text: index == 1 ? "已读取 3 个文件，未修改项目。" : "已梳理当前任务的上下文。"), linkedConversationId: nil))
            let running = index == 2
            if running { history[history.count - 1].blocks = [.reasoning(summary: "Reading the settings view", text: .inline(text: "The sidebar and the detail pane share one split view.")), .reasoning(summary: "Inspecting the project layout", text: .inline(text: "")), .tool(toolId: "sample-progress", title: "整理项目计划", state: .running, output: .inline(text: "正在整理计划。"), linkedConversationId: nil)] }
            snapshots[conversation.id] = ConversationSnapshot(conversation: conversation, contextRuntimeID: conversation.runtimeID, modelRecordKey: "sample-model", runState: running ? .running : .idle, stopTarget: running ? "preview-turn" : nil, messages: history,
                transcriptTurns: [
                    TranscriptTurn(id: "preview-work-" + conversation.id, userMessageId: history[0].id, segments: [TranscriptSegment(id: "preview-work-" + conversation.id, workMessageIds: [history[1].id], workSteps: [], workStatus: [], live: nil, reply: nil, isRunning: false, showsTurnDetails: true)], durationMs: nil, isRunning: false, canFork: false, outcome: .completed, settings: nil, usage: nil),
                    TranscriptTurn(id: "preview-answer-" + conversation.id, userMessageId: history[2].id, segments: [TranscriptSegment(id: "preview-answer-" + conversation.id, workMessageIds: running ? [history[3].id] : [], workSteps: [], workStatus: [], live: nil, reply: (running ? nil : history[3].id as String?).map { TranscriptBlockRange(id: $0, messageId: $0, start: 0, end: UInt32.max) }, isRunning: running, showsTurnDetails: true)], durationMs: nil, isRunning: running, canFork: !running, outcome: running ? nil : .completed, settings: nil, usage: nil)
                ],
                transcriptItems: [.message(id: history[0].id, messageId: history[0].id), .work(turnId: "preview-work-" + conversation.id, segmentId: "preview-work-" + conversation.id), .message(id: history[2].id, messageId: history[2].id)]
                    + (running ? [.work(turnId: "preview-answer-" + conversation.id, segmentId: "preview-answer-" + conversation.id)] : [.message(id: history[3].id, messageId: history[3].id)]) + history.dropFirst(4).map { .message(id: $0.id, messageId: $0.id) },
                transcriptOutline: history.filter { $0.role == .user }.map { TranscriptOutlineEntry(id: $0.id, messageId: $0.id) },
                transcriptMessageIdentities: history.map { TranscriptMessageIdentity(id: $0.id, messageId: $0.id) },
                actions: ConversationActions(inputAccess: .editable, canSend: !running, canCancel: running, canSwitch: true))
            if arguments.contains("--preview-composer-access"), index == 1 {
                snapshots[conversation.id]?.actions.inputAccess = .externalController
                snapshots[conversation.id]?.actions.canSend = false
            }
            if arguments.contains("--preview-runtime-recovery") {
                let retry: RuntimeRetry = index == 0 ? .waiting(attempt: 2, maximum: 5, atUnixMs: Int64(Date().addingTimeInterval(45).timeIntervalSince1970 * 1000)) : index == 1 ? .native : .exhausted(attempts: 5)
                let error = DeliveredMessage(id: "preview-retry-\(index)", role: .system, blocks: [.runtimeFailure(failure: index == 1 ? .serverOverloaded : .rateLimited, detail: index == 1 ? "The server is overloaded. Please try again later." : "HTTP 429: Too many requests. Please retry after the rate limit resets.", retry: retry)])
                snapshots[conversation.id]?.messages.append(error)
                snapshots[conversation.id]?.transcriptMessageIdentities.append(TranscriptMessageIdentity(id: error.id, messageId: error.id))
                snapshots[conversation.id]?.runState = index == 2 ? .failed : .running
                snapshots[conversation.id]?.actions.canCancel = index != 2
                snapshots[conversation.id]?.stopTarget = index != 2 ? "preview-turn" : nil
                snapshots[conversation.id]?.actions.canSend = index == 2
                snapshots[conversation.id]?.transcriptTurns[1].isRunning = index != 2
                snapshots[conversation.id]?.transcriptTurns[1].outcome = index == 2 ? .failed : nil
            }
            var listed = conversation
            if arguments.contains("--check-native-side-chat"), index == 2 {
                listed.forkParentID = "sample-0"
                listed.title = "调整设置页布局"
            }
            listed.group = .all
            listed.canRename = true
            listed.canDelete = true
            rows.append(listed)
        }
    }
}
