#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func runtimeInteractionChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    precondition(NSApp.activationPolicy() == .prohibited)
    if CommandLine.arguments.contains("--interaction-check-dark") { NSApp.appearance = NSAppearance(named: .darkAqua) }
    let directory = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] ?? "/tmp/velune-interaction-visual", isDirectory: true)
    try! FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    func settle() { RunLoop.main.run(until: Date().addingTimeInterval(0.12)) }
    @MainActor func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    func scrollFrames(in host: NSView) -> [String] {
        descendants(host).compactMap { $0 as? NSScrollView }.map {
            NSStringFromRect(host.convert($0.bounds, from: $0))
        }
    }
    @MainActor func capture(_ host: NSView, _ name: String) {
        host.wantsLayer = true
        host.effectiveAppearance.performAsCurrentDrawingAppearance {
            host.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        }
        host.layoutSubtreeIfNeeded(); settle(); host.layoutSubtreeIfNeeded(); host.displayIfNeeded()
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else {
            preconditionFailure("无法捕获原生会话 \(name)，视图尺寸 \(host.bounds)")
        }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(name + ".png"))
    }

    func mount(_ controller: SplitPaneContainerViewController, size: NSSize) -> NSWindow {
        let frame = NSRect(origin: .zero, size: size)
        controller.view.frame = frame
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.contentViewController = controller
        window.setContentSize(size)
        return window
    }

    var lifecycleWindow: NSWindow?
    var lifecycleHost: NSView?
    ConversationStore.checkInteractionDraftLifetime { workspace, phase in
        if lifecycleHost == nil {
            let controller = SplitPaneContainerViewController(window: workspace, previewEmpty: false)
            lifecycleWindow = mount(controller, size: NSSize(width: 800, height: 620))
            lifecycleHost = controller.view
        }
        guard let host = lifecycleHost else { preconditionFailure() }
        capture(host, "lifetime-" + phase)
        if ["returned", "context-returned", "failed"].contains(phase) {
            let editors = descendants(host).compactMap { $0 as? NSTextView }
            precondition(editors.contains { $0.string == "切换标签后仍保留的回答\n第二行" }, "真实Pane重新挂载后应显示已填写的回答和所在题目")
        }
    }
    lifecycleWindow?.contentViewController = nil
    lifecycleHost = nil; lifecycleWindow = nil
    let questions = [
        InteractionQuestion(id: "scope", text: "这次先处理哪一项？", options: [InteractionOption(id: "runtime", label: "运行时与会话历史（推荐）"), InteractionOption(id: "workspace", label: "工作区与标签页体验")], secret: false),
        InteractionQuestion(id: "notes", text: "有哪些需要保留的约束？", options: [], secret: false, defaultText: "保留已有会话和附件\n先验证聚焦、输入与提交后的状态", multiline: true),
        InteractionQuestion(id: "checks", text: "需要覆盖哪些检查？（可多选）", options: [InteractionOption(id: "core", label: "核心行为与历史恢复"), InteractionOption(id: "ui", label: "完整窗口中的原生界面")], secret: false, allowOther: true, multiple: true)
    ]
    let variants: [(String, InteractionKind, Bool)] = [
        ("async", .asyncUserInput(questions: questions, delivery: .conversationInput), false),
        ("sync", .userInput(questions: [InteractionQuestion(id: "text", text: "请输入项目名称", options: [], secret: false)]), false),
        ("closed-default", .userInput(questions: [
            InteractionQuestion(id: "closed", text: "只允许从以下选项中选择", options: [InteractionOption(id: "yes", label: "允许"), InteractionOption(id: "no", label: "拒绝")], secret: false, defaultText: "不可提交的隐藏自填值", allowOther: false),
            InteractionQuestion(id: "closed-multiple", text: "只允许勾选现有选项", options: [InteractionOption(id: "a", label: "Alpha"), InteractionOption(id: "b", label: "Beta")], secret: false, defaultText: "不可提交的隐藏自填值", allowOther: false, multiple: true)
        ]), false),
        ("multiline", .userInput(questions: [InteractionQuestion(id: "multiline", text: "补充需要保留的约束", options: [], secret: false, defaultText: "第一行默认值\n第二行默认值", multiline: true)]), false),
        ("multiple", .asyncUserInput(questions: [questions[2]], delivery: .conversationInput), false),
        ("secret", .userInput(questions: [InteractionQuestion(id: "secret", text: "请输入临时密码", options: [], secret: true)]), false),
        ("secret-options", .userInput(questions: [InteractionQuestion(id: "secret-other", text: "使用哪一种凭据？", options: [InteractionOption(id: "existing", label: "使用现有凭据")], secret: true, defaultText: "synthetic-hidden-default")]), false),
        ("readonly-secret", .asyncUserInput(questions: [InteractionQuestion(id: "readonly-secret", text: "需要父会话提供凭据", options: [], secret: true, defaultText: "synthetic-hidden-default")], delivery: .conversationInput), true),
        ("long", .asyncUserInput(questions: [InteractionQuestion(id: "long", text: String(repeating: "在保留现有输入、执行配置和会话历史的前提下，你希望如何安排接下来的验证？", count: 3), options: (1...5).map { InteractionOption(id: "opt-\($0)", label: "选项 \($0)：" + String(repeating: "逐项核对完整界面和焦点转换，保留未完成工作。", count: 2)) }, secret: false)], delivery: .conversationInput), false),
        ("readonly", .asyncUserInput(questions: questions, delivery: .conversationInput), true),
        ("native-child", .asyncUserInput(questions: questions, delivery: .nativeReply), true),
        ("forwarded-child", .userInput(questions: questions), false),
        ("approval", .approval(title: "允许读取这个目录？", detail: String(repeating: "仅检查合成项目目录中的源文件和配置。\n", count: 9), options: [InteractionOption(id: "allow", label: "允许一次"), InteractionOption(id: "deny", label: "拒绝")], mode: .standard), false),
        ("explicit-child", .approval(title: "允许 Write？", detail: "lab.txt", options: [
            InteractionOption(id: "deny", label: "拒绝"), InteractionOption(id: "allow", label: "允许这一次")
        ], mode: .explicit), false),
        ("native-only", .approval(title: "请在 Claude Code 中审阅计划", detail: "在这里可以取消请求。", options: [], mode: .nativeOnly), false)
    ]
    var metrics: [[String: String]] = []
    for (sizeName, width, height) in [("wide", 980.0, 740.0), ("narrow", 360.0, 560.0), ("short", 620.0, 380.0)] {
        for (name, kind, child) in variants {
            let device = DeviceStore.preview()
            var snapshot = device.previewSnapshots["sample-0"]!
            let source = ["forwarded-child", "explicit-child"].contains(name) ? InteractionSource(
                conversationId: name == "explicit-child" ? "claude:550e8400-e29b-41d4-a716-446655440000/agent-abc123" : "codex:01947f30-17d7-7000-8000-00000000b123",
                turnId: "turn-1", subAgent: true, approval: nil
            ) : nil
            snapshot.pendingInteractions = [RuntimeInteraction(id: "visual-\(name)", kind: kind, source: source)]
            if child { snapshot.conversation.parentConversationID = "synthetic-parent" }
            let parentOnly = name == "readonly" || name == "readonly-secret"
            snapshot.followUp.interactionReplies = [InteractionReplyAccess(interactionId: "visual-\(name)", allowed: !parentOnly, answerInParent: parentOnly, reason: parentOnly ? "请回到父会话回答这个问题。" : nil)]
            device.keepPreviewSnapshot(snapshot)
            let workspace = ConversationWindowModel(application: device, kind: .workspace)
            workspace.focused.store.selectConversation(id: "sample-0")
            workspace.tools.move(.composer, to: .builtIn)
            let tab = workspace.focused
            let controller = SplitPaneContainerViewController(window: workspace, previewEmpty: false)
            let window = mount(controller, size: NSSize(width: width, height: height))
            let host = controller.view
            let prefix = "\(sizeName)-\(name)"
            capture(host, prefix + "-initial")
            if let source {
                let visibleSource = descendants(host).compactMap { $0 as? NSTextField }.contains {
                    !$0.isHiddenOrHasHiddenAncestor && $0.stringValue.contains(source.conversationId)
                        && !$0.visibleRect.isEmpty && $0.visibleRect.width >= $0.bounds.width - 1
                        && $0.visibleRect.height >= $0.bounds.height - 1
                }
                NativeCheck.require(visibleSource, "父会话中的问题必须显示发起请求的子代理：\(prefix)")
            }
            let before = scrollFrames(in: host)
            settle()
            host.layoutSubtreeIfNeeded()
            let settled = scrollFrames(in: host)
            precondition(before == settled, "聚焦前表单布局仍在变化：\(prefix)\n\(before)\n\(settled)")
            tab.focusInteraction(); settle()
            capture(host, prefix + "-focus")
            let after = scrollFrames(in: host)
            precondition(before == after, "聚焦改变了表单/会话/输入滚动区的布局：\(prefix)\n\(before)\n\(after)")
            for field in descendants(host).compactMap({ $0 as? NSTextField }).filter({ $0.isEditable && $0.isEnabled && !$0.isHiddenOrHasHiddenAncestor }) {
                precondition(window.makeFirstResponder(field), "无法聚焦回答字段"); settle()
                let focused = scrollFrames(in: host)
                precondition(focused == after, "直接聚焦字段改变布局：\(prefix)")
            }
            if let editor = descendants(host).compactMap({ $0 as? NSTextView }).first(where: { $0.isEditable && !$0.isFieldEditor && !($0 is ComposerTextView) }) {
                precondition(window.makeFirstResponder(editor), "无法聚焦多行回答")
                editor.insertText("\n新增约束：" + String(repeating: "输入增长时表单不挤压其他区域。\n", count: 8), replacementRange: NSRange(location: (editor.string as NSString).length, length: 0))
                capture(host, prefix + "-typing")
                let typed = scrollFrames(in: host)
                precondition(typed == after, "多行内容增长改变布局：\(prefix)")
            }
            let buttons = descendants(host).compactMap { $0 as? NSButton }.filter { !$0.isHiddenOrHasHiddenAncestor }
            if name == "explicit-child" || name == "native-only" {
                let card = NativeCheck.unwrap(descendants(host).compactMap { $0 as? RuntimeInteractionView }.first, "需要展示原生请求")
                let actions = buttons.filter { $0.isDescendant(of: card) && $0.isEnabled }
                NativeCheck.require(actions.contains { $0.title == L10n.text("取消请求") }, "始终允许取消请求")
                if name == "explicit-child" {
                    NativeCheck.require(actions.contains { $0.title == L10n.text("允许这一次") }, "需要明确确认的选项不应标出数字快捷键")
                } else {
                    NativeCheck.require(!actions.contains { $0.title.contains(L10n.text("允许")) || $0.title.contains(L10n.text("拒绝")) }, "原端专属请求没有本地决定")
                }
                let key = NativeCheck.unwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: "2", charactersIgnoringModifiers: "2",
                    isARepeat: false, keyCode: 19), "生成数字键事件")
                card.keyDown(with: key)
                settle()
                NativeCheck.require(tab.store.pendingInteractions.contains { $0.id == card.interaction.id }, "数字键不能消费受保护的请求")
            }
            if let radio = buttons.first(where: { $0.title.contains("运行时与会话历史") }) {
                radio.performClick(nil); settle()
                precondition(radio.state == .on, "原生单选应选中")
                capture(host, prefix + "-selected")
            }
            if name == "forwarded-child" {
                let other = NativeCheck.unwrap(buttons.first { $0.title == L10n.text("其他回答") }, "应提供其他回答")
                let titleSize = (other.title as NSString).size(withAttributes: [.font: other.font ?? NSFont.systemFont(ofSize: 12)])
                NativeCheck.require(other.bounds.width >= titleSize.width && other.bounds.height < titleSize.height * 2,
                                    "其他回答应在一行内显示：\(prefix) \(other.bounds)")
                other.performClick(nil)
                let answer = descendants(host).compactMap { $0 as? NSTextField }.first {
                    $0.accessibilityIdentifier() == "interaction-answer-scope"
                }
                NativeCheck.require(other.state == .on && answer?.currentEditor() != nil &&
                                    window.firstResponder === answer?.currentEditor(), "选择其他回答后应能直接键入：\(prefix)")
                capture(host, prefix + "-other")
            }
            if name == "closed-default" {
                precondition(!buttons.contains { $0.state == .on }, "封闭选项不能从隐藏默认文本伪造选择")
            }
            if name == "secret-options", let other = buttons.first(where: { $0.title == "其他回答" }) {
                other.performClick(nil)
                let field = descendants(host).compactMap { $0 as? NSSecureTextField }.first
                precondition(field?.currentEditor() != nil && window.firstResponder === field?.currentEditor(),
                             "选择其他回答后应可直接键入")
            }
            guard let card = descendants(host).compactMap({ $0 as? RuntimeInteractionView }).first,
                  let scroller = descendants(card).compactMap({ $0 as? NSScrollView }).first else {
                preconditionFailure("未找到当前会话的原生问答区")
            }
            if let document = scroller.documentView {
                let bottom = max(0, document.bounds.height - scroller.contentView.bounds.height)
                scroller.contentView.scroll(to: NSPoint(x: 0, y: bottom))
                scroller.reflectScrolledClipView(scroller.contentView)
                capture(host, prefix + "-scrolled")
            }
            if name == "async" {
                let draft = tab.store.interactionDraft(for: snapshot.pendingInteractions[0])
                draft.selectedOptions[questions[0].id] = [questions[0].options[0].id]
                draft.values[questions[1].id] = "已填写且在失败后保留的回答\n第二行"
                draft.page = 1
                capture(host, prefix + "-answered")
                let answerID = "interaction-answer-\(questions[1].id)"
                guard let answer = descendants(card).compactMap({ $0 as? NSTextView })
                    .first(where: { $0.accessibilityIdentifier() == answerID }) else {
                    preconditionFailure("应显示原生多行回答字段")
                }
                ConversationStore.checkInteractionVisualBusy(tab.store, true, replying: false)
                precondition(tab.store.interactionReplyStatus(snapshot.pendingInteractions[0].id) == nil,
                             "普通刷新不能被投影为正在提交回答")
                capture(host, prefix + "-refreshing")
                precondition(answer.isEditable, "普通刷新时多行回答应可编辑")
                ConversationStore.checkInteractionVisualBusy(tab.store, true)
                precondition(tab.store.interactionReplyStatus(snapshot.pendingInteractions[0].id) == "正在提交回答")
                capture(host, prefix + "-submitting")
                precondition(!answer.isEditable, "提交时多行回答字段应禁用")
                ConversationStore.checkInteractionVisualBusy(tab.store, false)
                ConversationStore.checkInteractionVisualFailure(tab.store, "visual-\(name)", "连接暂时不可用，请重试；已填写的回答会保留。")
                capture(host, prefix + "-failed")
                precondition(answer.isEditable, "提交失败后应恢复回答编辑")
                precondition(draft.selectedOptions[questions[0].id] == [questions[0].options[0].id] && draft.values[questions[1].id]?.hasPrefix("已填写") == true, "提交中和失败后应保留已填答案")
                snapshot.pendingInteractions = []
                snapshot.followUp.interactionReplies = []
                device.keepPreviewSnapshot(snapshot); tab.store.selectConversation(id: "sample-0")
                capture(host, prefix + "-removed")
            }
            metrics.append(["case": prefix, "focusStable": "true", "scrollRegions": before.joined(separator: ";")])
            precondition(!window.isVisible)
            window.contentViewController = nil
            tab.store.close()
        }
    }
    try! JSONSerialization.data(withJSONObject: metrics, options: [.prettyPrinted, .sortedKeys]).write(to: directory.appendingPathComponent("geometry.json"))
    FileHandle.standardError.write(Data("PASS runtime interaction: full Pane composition at wide/narrow/short sizes; async/sync/secret/long/readonly/native-child/approval; focus and multiline input keep layout stable\n".utf8))
    exit(0)
}
#endif
