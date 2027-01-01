#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func usageInfoChecks() -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.prohibited)
    let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let output = URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"]!)
    precondition(output.path.hasPrefix("/tmp/velune-native-composer-") && output.lastPathComponent == "evidence")
    let usage = ConversationUsage(contextTokens: 58_000, contextWindow: 200_000,
                                  inputTokens: 2_224_883, cacheReadTokens: 2_172_208, outputTokens: 3_955,
                                  sessionTokens: 56_630, cacheReadComplete: true, tokensComplete: true)
    let total = conversationTokenDisplay(usage: usage)!
    precondition(total.exact == "56630")
    let text = L10n.text(total.shown)
    let path = "/synthetic/records/rollout.jsonl"
    let workingDirectory = "/synthetic/projects/velune"
    let board = NSPasteboard(name: .init("local.velune.session-info-check.\(UUID())"))

    func row(_ id: String, _ label: String, _ value: SessionInfoValue, _ exact: String?) -> SessionInfoRow {
        SessionInfoRow(id: id, label: LocalizedText(template: label, args: []), value: value, copyText: exact)
    }
    func section(_ id: String, _ label: String, _ rows: [SessionInfoRow]) -> SessionInfoSection {
        SessionInfoSection(id: id, title: LocalizedText(template: label, args: []), rows: rows)
    }
    let projection = SessionInfo(conversationId: "synthetic", sections: [
        section("location", "所在位置", [
            row("location.environment", "执行环境", .text(text: "本机"), "本机"),
            row("location.cwd", "工作目录", .text(text: workingDirectory), workingDirectory),
            row("location.project", "项目", .text(text: "Velune"), "Velune"),
            row("location.worktree", "Worktree／分支", .text(text: "develop"), "develop"),
        ]),
        section("usage", "用量", [
            row("usage.created", "创建时间", .text(text: "2026-12-26 09:00:00"), "2026-12-26 09:00:00"),
            row("usage.tokens", "累计 Token", .localized(text: total.shown), total.exact),
            row("usage.context", "上下文占用", .text(text: "58k / 200k（29%）"), "58000"),
        ]),
        section("identity", "标识与记录", [
            row("identity.nativeId", "原生 ID", .text(text: "synthetic-session-42"), "synthetic-session-42"),
            row("identity.path", "原生记录位置", .text(text: path + " (3.0 MB)"), path)
        ])
    ])
    let device = DeviceStore.preview()
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let info = SessionInfoViewController(store: model.focused.store, pasteboard: board)
    info.renderForCheck(projection)
    let status = ConversationStatusDetailsController(section: .conversation)
    status.update(status: ConversationStatus(conversationID: "synthetic", directory: "/synthetic/project", usage: usage),
                  accounts: [], branch: "develop", display: .used, quotaDisplay: .used, quotaProblem: nil)

    func views(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(views) }
    func capture(_ name: String, _ view: NSView, _ size: NSSize) {
        let window = OffscreenMessageEditorWindow(contentRect: NSRect(origin: .zero, size: size),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        let surface = EnvironmentSurface(frame: NSRect(origin: .zero, size: size))
        window.contentView = surface
        surface.fill(with: view)
        defer { view.removeFromSuperview() }
        let previous = app.appearance
        defer { app.appearance = previous }
        let appearances: [(String, NSAppearance.Name)] = [("", .aqua), ("-dark", .darkAqua)]
        for (suffix, appearance) in appearances {
            let theme = NSAppearance(named: appearance)
            app.appearance = theme
            window.appearance = theme
            surface.appearance = theme
            surface.layoutSubtreeIfNeeded()
            let labels = views(view).compactMap { ($0 as? NSTextField)?.stringValue }
            precondition(labels.filter { $0 == text }.count == 1 && text.contains("56.6k") && text.contains("2.2M"))
            precondition(!labels.contains { $0.contains("账户额度") || $0.contains("该运行时没有提供") })
            surface.needsDisplay = true
            let bitmap = surface.bitmapImageRepForCachingDisplay(in: surface.bounds)!
            surface.effectiveAppearance.performAsCurrentDrawingAppearance {
                surface.cacheDisplay(in: surface.bounds, to: bitmap)
            }
            try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent(name + suffix + ".png"))
        }
        precondition(app.activationPolicy() == .prohibited && !app.isActive && !window.isVisible && !window.isKeyWindow)
        precondition(NSWorkspace.shared.frontmostApplication?.processIdentifier == frontmost)
    }
    let infoSize = NSSize(width: 460, height: 420)
    let infoHost = NSView(frame: NSRect(origin: .zero, size: infoSize))
    info.view.frame = infoHost.bounds
    infoHost.addSubview(info.view)
    capture("session-info", infoHost, infoSize)
    func copy(_ id: String, expected: String) {
        let button = views(infoHost).compactMap { $0 as? NSButton }.first {
            $0.identifier?.rawValue == "session-info-copy-" + id && !$0.isHiddenOrHasHiddenAncestor
        }
        precondition(button != nil, "缺少可见的复制按钮")
        button?.performClick(nil)
        precondition(board.string(forType: .string) == expected, "复制时应使用精确值")
    }
    func records() -> DisclosureRow {
        nativeCheckControl(infoHost, "session-info-records", as: DisclosureRow.self)!
    }
    precondition(!records().isAccessibilityExpanded())
    precondition(views(infoHost).contains { ($0 as? NSTextField)?.stringValue == "…/projects/velune" && $0.toolTip == workingDirectory })
    copy("location.cwd", expected: workingDirectory)
    copy("usage.tokens", expected: total.exact)
    records().performClick(nil)
    infoHost.layoutSubtreeIfNeeded()
    copy("identity.path", expected: path)
    var refreshed = projection
    refreshed.sections[1].rows.append(row("usage.cost", "费用", .text(text: "$0.0620"), "0.062"))
    info.renderForCheck(refreshed)
    infoHost.layoutSubtreeIfNeeded()
    precondition(records().isAccessibilityExpanded(), "用量更新不能收起已展开的记录")
    capture("session-info-records", infoHost, infoSize)
    let buttons = views(infoHost).compactMap { $0 as? NSButton }.filter {
        $0.identifier?.rawValue.hasPrefix("session-info-copy-") == true && !$0.isHiddenOrHasHiddenAncestor
    }
    let edges = buttons.map { infoHost.convert($0.bounds, from: $0).maxX }
    precondition(!edges.isEmpty && edges.allSatisfy { abs($0 - edges[0]) < 2 }, "复制操作应在同一列，便于连续选取")
    let worktree = views(infoHost).compactMap { $0 as? NSTextField }.first { $0.stringValue == "Worktree／分支" }!
    precondition(worktree.frame.width >= worktree.attributedStringValue.size().width - 1, "Worktree 和分支标签应能完整阅读")
    info.renderForCheck(SessionInfo(conversationId: "another", sections: refreshed.sections))
    precondition(!records().isAccessibilityExpanded(), "其他会话默认收起标识与记录")
    board.releaseGlobally()
    capture("status-details", status.view, NSSize(width: 400, height: max(240, status.initialPopoverSize().height)))
    print("PASS: 两处展示同一用量，离屏绘制时未取得桌面焦点")
    exit(0)
}
#endif
