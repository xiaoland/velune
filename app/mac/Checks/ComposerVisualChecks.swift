#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

// Compare the rendered arc itself, independently of the percentage in the button title.
@MainActor private func contextRingCoverage(_ pin: NSButton) -> CGFloat {
    guard pin.imagePosition == .imageLeading, let image = pin.image, image.isTemplate,
          let data = image.tiffRepresentation, let bitmap = NSBitmapImageRep(data: data) else {
        preconditionFailure("上下文百分比前缺少可着色的进度圆环")
    }
    var coverage: CGFloat = 0
    for y in 0..<bitmap.pixelsHigh {
        for x in 0..<bitmap.pixelsWide {
            coverage += bitmap.colorAt(x: x, y: y)!.alphaComponent
        }
    }
    return coverage
}

@MainActor func composerVisualStateChecks(directory: URL) {
    let appearance = NSAppearance(named: CommandLine.arguments.contains("--editor-check-dark") ? .darkAqua : .aqua)
    var observations: [String] = []
    ConversationStore.inspectComposerVisualStates { workspace, state, snapshot in
        // Idle and compacted cover the width transitions and context indicator.
        // The other states exercise their changing controls at the constrained width.
        let widths: [CGFloat] = state == "idle" || state == "compacted" ? [360, 520, 1000] : [360]
        for width in widths {
            let model = workspace.composer(for: workspace.focused)
            let store = workspace.focused.store
            let text = state == "idle" ? "" : String(repeating: "检查输入长内容增长与滚动，保留执行配置。\n", count: 18)
            model.fillIfEmpty(text, attachments: [])
            let composer = ComposerViewController(store: store, model: model, layout: workspace, send: {}, steer: {},
                submission: { ComposerContext(tab: workspace.focused, model: model).submission() }, resume: {}, fillsHeight: true)
            let host = composer.view
            let window = NSWindow(contentRect: .init(x: 0, y: 0, width: width, height: 360), styleMask: [.borderless], backing: .buffered, defer: false)
            window.appearance = appearance
            window.contentViewController = composer
            composerCheckBackground(host)
            window.setContentSize(NSSize(width: width, height: 360))
            @MainActor func settle() { host.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.12)); host.layoutSubtreeIfNeeded() }
            @MainActor func capture(_ suffix: String) {
                host.displayIfNeeded()
                guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("Missing native composer bitmap") }
                host.cacheDisplay(in: host.bounds, to: bitmap)
                try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("\(state)-\(Int(width))-\(suffix).png"))
            }
            settle()
            precondition(window.makeFirstResponder(nil))
            settle(); capture("blur")
            precondition(abs(host.bounds.width - width) < 1, "离屏输入栏宽度与样例不符")
            precondition(composer.execution.choicesView.arrangedSubviews.filter { !$0.isHidden }.map { $0.accessibilityIdentifier() }
                         == ["composer-agent-model"], "已有会话底栏只应显示执行设置摘要")
            if width == 360 { precondition(composer.isFooterWrapped, "360pt 应切换为两行原生底栏") }
            if width == 1000, state == "idle" { precondition(!composer.isFooterWrapped, "1000pt 空闲输入应采用单行底栏") }
            if state == "idle" || state == "compacted" {
                guard let pin = composerCheckButton(in: host, id: "composer-status-contextUsage"),
                      let submit = composerCheckButton(in: host, id: "composer-submit") else {
                    preconditionFailure("缺少会话状态或发送按钮")
                }
                precondition(pin.contentTintColor == (state == "idle" ? .systemOrange : .secondaryLabelColor), "上下文状态项应随用量更新预警颜色")
                // The rounded submit button includes a transparent bezel outside its alignment rect.
                let statusFrame = host.convert(pin.alignmentRect(forFrame: pin.frame), from: pin.superview)
                let submitFrame = host.convert(submit.alignmentRect(forFrame: submit.frame), from: submit.superview)
                precondition(pin.bounds.height >= 22, "状态按钮应保留点击高度")
                let gap = submitFrame.minX - statusFrame.maxX
                precondition((0...14).contains(gap) && abs(statusFrame.midY - submitFrame.midY) <= 2,
                             "单行或折行时状态都应紧邻发送按钮左侧：\(statusFrame) / \(submitFrame)")
                let used = contextRingCoverage(pin)
                precondition(pin.title == StatusFormat.percent(state == "idle" ? 0.75 : 0.06)
                             && pin.accessibilityLabel() == "上下文" && pin.toolTip == pin.accessibilityValue() as? String
                             && pin.toolTip?.contains("已用") == true && used > 0, "已用百分比与辅助说明应同步")
                if state == "idle" {
                    store.device.setContextUsageDisplay(.remaining)
                    settle(); capture("remaining")
                    let remaining = contextRingCoverage(pin)
                    let percent = StatusFormat.percent(0.25)
                    precondition(pin.title == (composer.isFooterWrapped ? percent : "剩余 " + percent)
                                 && (pin.accessibilityValue() as? String)?.contains("剩余") == true
                                 && pin.contentTintColor == .systemOrange && remaining < used,
                                 "剩余 25% 的圆弧应短于已用 75%，同时保留预警色")
                    if width == 520 {
                        var sample = snapshot
                        sample.usage.contextWindow = nil
                        store.checkAccess.apply(sample)
                        settle(); capture("unknown-window")
                        precondition(pin.image == nil && !pin.title.contains("%")
                                     && pin.toolTip?.contains("模型窗口未知") == true && pin.contentTintColor == .secondaryLabelColor,
                                     "窗口未知时只显示已用 token 数并清除旧圆环")
                        sample.usage.contextWindow = 100_000
                        store.checkAccess.apply(sample)
                        settle(); capture("exhausted")
                        precondition(pin.contentTintColor == .systemRed && pin.title.contains(StatusFormat.percent(0))
                                     && contextRingCoverage(pin) < remaining, "超过窗口时剩余进度应归零并保留红色轨道")
                        store.checkAccess.apply(snapshot)
                    }
                    store.device.setContextUsageDisplay(.used)
                    settle()
                }
            }
            if width == 360 || width == 1000 {
                let context = ComposerContext(tab: workspace.focused, model: model)
                if let effort = context.displayedEffort {
                    let control = composerCheckButton(in: host, id: "composer-agent-model")
                    let label = width == 1000 ? control?.title : control?.accessibilityValue() as? String
                    precondition(label?.contains("（\(effort)）") == true,
                                 "底栏应显示生效的推理档位")
                }
            }
            if width == 360, state == "idle" || state == "queue" {
                window.setContentSize(NSSize(width: 230, height: 360))
                settle()
                capture("split-width")
                precondition(composer.isFooterWrapped)
                guard let execution = composerCheckButton(in: host, id: "composer-agent-model") else {
                    preconditionFailure("缺少原生执行设置入口")
                }
                let frame = host.convert(execution.bounds, from: execution)
                precondition(frame.width >= 29 && frame.height >= 18 && host.bounds.insetBy(dx: -1, dy: -1).contains(frame),
                             "窄分栏执行入口不可点击：\(frame)")
                if let attachment = composerCheckButton(in: host, id: "composer-attach") {
                    precondition(attachment.frame.width >= 17, "窄分栏的附件按钮应保留点击尺寸")
                }
                if state == "idle" {
                    let file = directory.appendingPathComponent("用于检查窄分栏完整显示超限原因的合成附件.txt")
                    precondition(FileManager.default.createFile(atPath: file.path, contents: nil))
                    let handle = try! FileHandle(forWritingTo: file)
                    try! handle.truncate(atOffset: composerAttachmentByteLimit() + 1)
                    try! handle.close()
                    let context = ComposerContext(tab: workspace.focused, model: model)
                    context.bindInput()
                    model.addAttachments([file])
                    let deadline = Date().addingTimeInterval(2)
                    while model.attachmentCheckPending, Date() < deadline {
                        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
                    }
                    settle()
                    capture("oversize")
                    let warning = host.subviews.compactMap { $0 as? NSTextField }.first { $0.stringValue.contains("20 MiB") }
                    precondition(warning?.isHidden == false && warning!.frame.height > 30,
                                 "超限原因应在窄分栏完整显示")
                    precondition(composerCheckButton(in: host, id: "composer-submit")?.isEnabled == false &&
                                 !context.submission().canSubmitDraft, "附件超限期间必须禁止发送")
                    model.removeAttachment(file)
                    try! FileManager.default.removeItem(at: file)
                    settle()
                    precondition(context.attachmentDeliveryIssue == nil && warning?.isHidden == true)
                }
                window.setContentSize(NSSize(width: width, height: 360))
                settle()
            }
            let choiceFrame = host.convert(composer.execution.choicesView.bounds, from: composer.execution.choicesView)
            let statusFrame = host.convert(composer.actions.row.bounds, from: composer.actions.row)
            if !composer.actions.row.arrangedSubviews.allSatisfy(\.isHidden) {
                let tolerance: CGFloat = 1
                precondition(host.bounds.insetBy(dx: -tolerance, dy: -tolerance).contains(choiceFrame), "执行入口超出输入栏")
                precondition(host.bounds.insetBy(dx: -tolerance, dy: -tolerance).contains(statusFrame), "发送操作超出输入栏")
            }
            let before = model.textView.map { host.convert($0.bounds, from: $0) }
            if let editor = model.textView, editor.isEditable { precondition(window.makeFirstResponder(editor), "Synthetic editor must actually receive focus") }
            settle(); capture("focus")
            let after = model.textView.map { host.convert($0.bounds, from: $0) }
            if let before, let after { precondition(abs(before.height - after.height) < 1 && abs(before.minY - after.minY) < 1, "Composer focus moved layout: \(state)") }
            observations.append("\(state) \(Int(width)): focus frame stable; viewport \(Int(model.textView?.enclosingScrollView?.frame.height ?? 0))pt")
            let controller = SplitPaneContainerViewController(window: workspace, previewEmpty: false)
            let pane = controller.view
            let paneWindow = NSWindow(contentRect: .init(x: 0, y: 0, width: width, height: 700), styleMask: [.borderless], backing: .buffered, defer: false)
            paneWindow.appearance = appearance
            paneWindow.contentViewController = controller
            paneWindow.setContentSize(NSSize(width: width, height: 700))
            composerCheckBackground(pane)
            pane.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.15)); pane.layoutSubtreeIfNeeded()
            if let bitmap = pane.bitmapImageRepForCachingDisplay(in: pane.bounds) {
                pane.cacheDisplay(in: pane.bounds, to: bitmap)
                try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("\(state)-\(Int(width))-pane.png"))
            }
            @MainActor func hasCompleteTooltip(_ view: NSView) -> Bool {
                if let handle = view as? TabItemView, handle.toolTip == snapshot.conversation.title { return true }
                return view.subviews.contains(where: hasCompleteTooltip)
            }
            precondition(hasCompleteTooltip(pane), "Truncated tab must retain complete native tooltip")
            if state == "compacted", width == 520 {
                composerCheckButton(in: host, id: "composer-status-contextUsage")?.performClick(nil)
                guard let detailController = composer.execution.status.checkDetails else { preconditionFailure("没有打开会话状态") }
                let details = detailController.view
                let size = detailController.initialPopoverSize()
                precondition(size.height < 300, "较短的状态明细不应保留整页空白")
                let native = NSWindow(contentRect: .init(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
                native.appearance = appearance
                native.contentViewController = detailController
                native.setContentSize(size)
                composerCheckBackground(details)
                details.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.15)); details.layoutSubtreeIfNeeded()
                if let bitmap = details.bitmapImageRepForCachingDisplay(in: details.bounds) {
                    details.cacheDisplay(in: details.bounds, to: bitmap)
                    try! bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("compacted-status.png"))
                }
                native.contentViewController = nil
                native.contentView = nil
            }
            precondition(!paneWindow.isVisible && !window.isVisible && NSApp.activationPolicy() == .prohibited)
            paneWindow.contentViewController = nil
            paneWindow.contentView = nil
            window.contentViewController = nil
            window.contentView = nil
        }
    }
    try! observations.joined(separator: "\n").write(to: directory.appendingPathComponent("measurements.txt"), atomically: true, encoding: .utf8)
    FileHandle.standardError.write(Data("PASS native composer visual states: all states at 360pt; idle and compacted also at 520/1000pt; blur/focus frame stability\n".utf8))
}
#endif
