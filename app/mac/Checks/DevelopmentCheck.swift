#if VELUNE_DEV_CHECKS
import AppKit

@MainActor
enum DevelopmentCheck {
    private enum Phase { case beforeAppBootstrap, inApp }

    private struct LaunchCheck {
        let flag: String
        let phase: Phase
        let requires: String?
        let run: @MainActor () -> Never

        init(_ flag: String, _ phase: Phase, requires: String? = nil, run: @escaping @MainActor () -> Never) {
            self.flag = flag
            self.phase = phase
            self.requires = requires
            self.run = run
        }
    }

    private static let arguments = Set(CommandLine.arguments.dropFirst())
    static var checksSidebarShortcut: Bool { arguments.contains("--check-sidebar-shortcut") }
    static var checksAppKitBootstrap: Bool { arguments.contains("--check-appkit-bootstrap") }
    static var checksQuitRefusal: Bool { arguments.contains("--check-quit-refusal") }
    static var checksApplicationBootstrap: Bool { checksSidebarShortcut || checksAppKitBootstrap }

    static func configureBackgroundApplication() {
        let background = Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true
        NativeCheck.require(!checksApplicationBootstrap || background, "AppKit bootstrap checks require a background-only bundle")
        guard background else { return }
        let app = checksQuitRefusal ? QuitCheckApplication.shared : NSApplication.shared
        _ = app.setActivationPolicy(.prohibited)
        NativeCheck.require(app.activationPolicy() == .prohibited && !app.isActive)
    }

    static var usesCustomSidebarShortcut: Bool { arguments.contains("--sidebar-shortcut-custom") }
    static let customSidebarShortcut = Shortcut("s", [.option, .control])
    private static let earlyExperienceOptions: Set<String> = [
        "--experience-message-editor-offscreen",
        "--experience-fork-send-only",
        "--experience-fork-only",
        "--experience-claude-compact-edit-only",
        "--experience-appearance-zoom-only",
        "--experience-runtime-editor-only",
        "--experience-model-auto-compaction-only",
        "--experience-compaction-only",
        "--experience-native-row-order-only",
        "--experience-sidebar-only",
        "--experience-navigation-only",
        "--experience-window-lifecycle-only",
        "--experience-runtime-recovery-only",
        "--experience-runtime-resolution-only",
    ]
    private static let retiredComposerChecks: Set<String> = [
        "--check-composer-sharing",
        "--check-composer-state",
        "--check-composer-recovery-write",
        "--check-composer-recovery-read",
    ]

    private static let launchChecks: [LaunchCheck] = [
        .init("--check-runtime-workspaces", .beforeAppBootstrap, run: runtimeWorkspaceChecks),
        .init("--check-device-settings", .beforeAppBootstrap, run: deviceSettingsChecks),
        .init("--check-wave4-settings", .beforeAppBootstrap, run: wave4SettingsChecks),
        .init("--check-project-library", .beforeAppBootstrap, run: projectLibraryChecks),
        .init("--check-group-creation", .beforeAppBootstrap, run: groupCreationCheck),
        .init("--check-conversation-requests", .beforeAppBootstrap, run: conversationRequestChecks),
        .init("--check-cohub-ui", .beforeAppBootstrap, run: cohubUIChecks),
        .init("--check-usage-info", .beforeAppBootstrap, run: usageInfoChecks),
        .init("--check-history-window", .beforeAppBootstrap, run: historyWindowChecks),
        .init("--check-xurl-copy", .beforeAppBootstrap, run: xurlCopyChecks),
        .init("--check-codex-window", .beforeAppBootstrap, run: codexWindowChecks),
        .init("--check-notification-navigation", .beforeAppBootstrap, run: notificationNavigationChecks),
        .init("--check-outgoing-submissions", .beforeAppBootstrap, run: outgoingSubmissionChecks),
        .init("--check-pane-headers", .beforeAppBootstrap, run: paneHeaderChecks),
        .init("--check-sidebar-toolbar", .beforeAppBootstrap, run: sidebarToolbarChecks),
        .init("--check-telemetry-shutdown", .beforeAppBootstrap, run: telemetryShutdownChecks),
        .init("--check-problem-journal", .beforeAppBootstrap, run: problemJournalChecks),
        .init("--check-restart-shutdown", .beforeAppBootstrap, run: restartShutdownChecks),
        .init("--check-quit-refusal", .beforeAppBootstrap, run: quitRefusalChecks),
        .init("--check-shell-motion", .beforeAppBootstrap, run: shellMotionChecks),
        .init("--check-dock-focus", .beforeAppBootstrap, run: dockFocusChecks),
        .init("--check-background-notifications", .beforeAppBootstrap, run: backgroundNotificationChecks),
        .init("--check-provider-analytics", .beforeAppBootstrap, run: providerAnalyticsOffscreenChecks),
        .init("--check-analytics-e2e", .beforeAppBootstrap, run: analyticsCoreEndToEndChecks),
        .init("--check-archived-conversations", .beforeAppBootstrap, run: archivedConversationsChecks),
        .init("--check-palette-ime", .beforeAppBootstrap, run: commandPaletteChecks),
        .init("--check-list-pagination", .beforeAppBootstrap, run: conversationPaginationChecks),
        .init("--check-mark-read-evidence", .beforeAppBootstrap, run: markReadEvidenceCheck),
        .init("--check-session-inbox", .beforeAppBootstrap, run: conversationInboxChecks),
        .init("--capture-list-keyboard", .beforeAppBootstrap, run: captureListKeyboardPreview),
        .init("--check-list-reveal", .beforeAppBootstrap, run: conversationListRevealChecks),
        .init("--check-fork-tree", .beforeAppBootstrap, run: conversationForkTreeChecks),
        .init("--check-palette-search", .beforeAppBootstrap, run: conversationPaginationChecks),
        .init("--check-restored-tab-titles", .beforeAppBootstrap, run: conversationPaginationChecks),
        .init("--check-wave3a-tools", .beforeAppBootstrap, run: wave3AToolChecks),
        .init("--check-background-tasks", .beforeAppBootstrap, run: backgroundTaskChecks),
        .init("--check-continuation-preparation", .beforeAppBootstrap, run: continuationPreparationChecks),
        .init("--check-queued-message-editor", .beforeAppBootstrap, run: queuedMessageEditorChecks),
        .init("--check-native-side-chat", .beforeAppBootstrap, run: nativeSideChatPresentationChecks),
        .init("--check-markdown-table-drawing", .beforeAppBootstrap, run: markdownTableDrawingChecks),
        .init("--check-execution-pickers", .beforeAppBootstrap, run: runExecutionPickerChecks),
        .init("--check-composer-ownership", .beforeAppBootstrap, run: composerOwnershipCheck),
        .init("--check-composer-controls", .beforeAppBootstrap, requires: "--check-editor-visual", run: runEditorVisualCheck),
        .init("--check-new-tab", .inApp, run: composerOwnershipCheck),
        .init("--check-composer-controls", .inApp, run: composerControlsCheck),
        .init("--check-runtime-interactions", .inApp, run: runtimeInteractionChecks),
        .init("--check-aggregated-list", .inApp, run: aggregatedListChecks),
        .init("--check-message-experience", earlyExperienceOptions.isDisjoint(with: arguments) ? .inApp : .beforeAppBootstrap,
              run: messageExperienceChecks),
    ]

    static func runBeforeAppBootstrap(admit: () -> Void) {
        let retiredNativeChecks = [
            "--experience-workspace-only": "navigation",
            "--experience-visual-only": "appearance-zoom",
            "--check-credits": "controls",
        ]
        for (flag, replacement) in retiredNativeChecks where arguments.contains(flag) {
            FileHandle.standardError.write(Data("旧检查 \(flag) 已退役；请使用 scripts/check-macos-composer.py \(replacement)。\n".utf8))
            exit(2)
        }
        guard let check = requestedLaunchCheck(in: .beforeAppBootstrap) else { return }
        admit()
        configureBackgroundApplication()
        check.run()
    }

    static func runInApp() {
        if !retiredComposerChecks.isDisjoint(with: arguments) {
            FileHandle.standardError.write(Data("旧 Composer 双所有权检查已退役；请使用 --check-composer-ownership --composer-check-content-target 与 --check-composer-controls。\n".utf8))
            exit(2)
        }
        if let check = requestedLaunchCheck(in: .inApp) { check.run() }
    }

    private static func requestedLaunchCheck(in phase: Phase) -> LaunchCheck? {
        launchChecks.first { check in
            check.phase == phase
                && arguments.contains(check.flag)
                && (check.requires.map(arguments.contains) ?? true)
        }
    }

    private static func runEditorVisualCheck() -> Never {
        let path = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] ?? "/tmp/velune-next-ux/composer"
        let directory = URL(fileURLWithPath: path, isDirectory: true)
        try! FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        messageEditorVisualCheck(directory: directory)
        exit(0)
    }

    private static func runExecutionPickerChecks() -> Never {
        let directory = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"].map {
            URL(fileURLWithPath: $0, isDirectory: true)
        }
        checkExecutionPickers(directory: directory)
        exit(0)
    }

    static func runAfterWindowStart(_ window: ConversationWindowModel) {
        if arguments.contains("--check-split-panes"), !window.isSplit {
            window.split(.horizontal)
            window.openInNewTab()
            window.split(.vertical)
        }
        if arguments.contains("--check-tool-windows") {
            window.tools.move(.list, to: .window)
            window.tools.move(.outline, to: .window)
            window.tools.move(.composer, to: .window)
        }
        if arguments.contains("--check-send-queue") { window.focused.checkSendQueue() }
        if arguments.contains("--check-edit-message") { window.focused.checkEditMessage() }
        if arguments.contains("--check-list-actions") { window.checkListActions() }
        if arguments.contains("--check-side-chat") { window.checkSideChat() }
        if arguments.contains("--check-dock-areas") {
            window.tools.move(.outline, to: .docked(.left))
            window.tools.move(.list, to: .docked(.right))
            window.tools.move(.composer, to: .docked(.bottom))
        }
        guard window.application.isPreview else { return }
        if arguments.contains("--check-composer-minimum") {
            window.tools.bottomHeight = Double(ComposerTextView.minimumHeight + 54)
            UserDefaults.standard.set(true, forKey: "NSQuitAlwaysKeepsWindows")
        }
    }
}
#endif
