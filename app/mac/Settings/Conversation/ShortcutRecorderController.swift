import AppKit
import Combine

@MainActor final class ShortcutRecorderController: SettingsFormController, NSSearchFieldDelegate {
    private struct Row {
        let binding: NSButton
        let reset: NSButton
        let reason: NSTextField
    }

    private let shortcuts = KeyboardShortcutSettings.shared
    private let hotKeys = GlobalHotKeys.shared
    private let search = NSSearchField()
    private let results = SettingsFormView()
    private var rows: [ShortcutCommand: Row] = [:]
    private var subscriptions: Set<AnyCancellable> = []
    private var monitor: Any?
    private var keyWindowSubscription: AnyCancellable?
    private var recording: ShortcutCommand?
    private var refusal: String?
    private var scope: ShortcutCommand.Menu?
    private lazy var resetAll = SettingsControls.button(L10n.text("全部恢复默认")) { [weak self] in
        self?.stopRecording()
        self?.shortcuts.resetAll()
    }

    override func loadView() {
        super.loadView()
        search.placeholderString = L10n.text("搜索命令")
        search.delegate = self
        search.setAccessibilityLabel(L10n.text("搜索快捷键命令"))
        let scopes = ShortcutCommand.Menu.allCases
        let picker = SettingsControls.popup(L10n.text("作用域"), options: [L10n.text("所有作用域")] + scopes.map { L10n.text($0.rawValue) }, selected: 0) {
            [weak self] index in
            self?.scope = index == 0 ? nil : scopes[index - 1]
            self?.rebuild()
        }
        picker.identifier = NSUserInterfaceItemIdentifier("settings.shortcuts.scope")
        search.widthAnchor.constraint(greaterThanOrEqualToConstant: 190).isActive = true
        form.add(ToolUI.row(search, picker, resetAll))
        form.add(results)
        shortcuts.$changed.combineLatest(hotKeys.$failed).receive(on: DispatchQueue.main).sink { [weak self] _ in
            self?.updateRows()
        }.store(in: &subscriptions)
        rebuild()
    }

    func controlTextDidChange(_ notification: Notification) {
        guard (search.currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        rebuild()
    }

    private func rebuild() {
        stopRecording()
        results.clear()
        rows.removeAll()
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        for menu in ShortcutCommand.Menu.allCases where scope == nil || scope == menu {
            let commands = ShortcutCommand.allCases.filter {
                $0.menu == menu && (query.isEmpty || ([$0.title, $0.rawValue] + $0.searchTerms).contains {
                    $0.localizedStandardContains(query)
                })
            }
            guard !commands.isEmpty else { continue }
            results.section(menu.sectionTitle)
            for command in commands { addRow(command) }
        }
        if rows.isEmpty { results.note(L10n.text("没有匹配的快捷键。")) }
        updateRows()
    }

    private func addRow(_ command: ShortcutCommand) {
        let binding = SettingsControls.button(L10n.text("无")) { [weak self] in self?.record(command) }
        binding.font = .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        binding.setContentCompressionResistancePriority(.required, for: .horizontal)
        binding.widthAnchor.constraint(greaterThanOrEqualToConstant: 122).isActive = true
        let reset = SettingsControls.button(L10n.text("恢复")) { [weak self] in
            self?.stopRecording()
            self?.shortcuts.reset(command)
        }
        reset.toolTip = command.standard.map { L10n.text("恢复为 {value}", $0.title) } ?? L10n.text("恢复为无快捷键")
        reset.setAccessibilityLabel(L10n.text("恢复{value}的默认快捷键", command.title))
        let reason = SettingsControls.label("", secondary: true)
        reason.textColor = .systemRed
        let title = SettingsControls.label(command.title)
        let labels = ToolUI.column([title, reason], spacing: 3)
        reason.widthAnchor.constraint(equalTo: labels.widthAnchor).isActive = true
        results.add(ToolUI.row(labels, NSView(), reset, binding))
        rows[command] = Row(binding: binding, reset: reset, reason: reason)
    }

    private func updateRows() {
        ToolUI.availability(resetAll, blocked: shortcuts.changed.isEmpty ? L10n.text("所有快捷键均为默认值。") : nil)
        for (command, row) in rows {
            let title = recording == command ? L10n.text("按下快捷键…") : shortcuts.shortcut(command)?.title ?? L10n.text("无")
            row.binding.title = title
            row.binding.setAccessibilityLabel(L10n.text("{0}，{1}", command.title, title))
            row.reset.isHidden = shortcuts.changed[command] == nil
            let reason = (recording == command ? refusal : nil)
                ?? (hotKeys.failed.contains(command) ? L10n.text("系统或其他应用已占用这个组合。") : "")
            let instruction = L10n.text("按 ⌫ 移除，再点一次取消。")
            let help = reason.isEmpty ? L10n.text("点按绑定后录制组合键。按 ⌫ 移除绑定，再点按一次取消录制。") : reason
            row.binding.setAccessibilityHelp(help)
            row.binding.toolTip = help
            row.reason.stringValue = reason.isEmpty && recording == command ? instruction : reason
            row.reason.textColor = reason.isEmpty ? .secondaryLabelColor : .systemRed
            row.reason.isHidden = row.reason.stringValue.isEmpty
        }
    }

    private func record(_ command: ShortcutCommand) {
        let alreadyRecording = recording == command
        stopRecording()
        guard !alreadyRecording, let window = view.window,
              NSApp.activationPolicy() != .prohibited else { return }
        recording = command
        shortcuts.recordedCommand = command
        window.makeFirstResponder(rows[command]?.binding)
        keyWindowSubscription = NotificationCenter.default.publisher(for: NSWindow.didResignKeyNotification, object: window)
            .sink { [weak self] _ in self?.stopRecording() }
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .leftMouseDown, .rightMouseDown]) { [weak self, weak window] event in
            guard let self, event.window === window else { return event }
            if event.type != .keyDown {
                if let button = rows[command]?.binding, event.hitContentView?.isDescendant(of: button) != true {
                    stopRecording()
                }
                return event
            }
            take(event, for: command)
            return nil
        }
        updateRows()
    }

    func stopRecording() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        keyWindowSubscription = nil
        if let recording, shortcuts.recordedCommand == recording { shortcuts.recordedCommand = nil }
        recording = nil
        refusal = nil
        if isViewLoaded { updateRows() }
    }

    private func take(_ event: NSEvent, for command: ShortcutCommand) {
        guard let shortcut = Shortcut(event: event) else { NSSound.beep(); return }
        if shortcut == Shortcut("delete", []) {
            shortcuts.set(nil, for: command)
        } else if !shortcut.isUsable {
            refuse(L10n.text("{value} 会挡住输入。请加上 ⌘、⌃ 或 ⌥。", shortcut.title))
            return
        } else if let holder = shortcuts.holder(of: shortcut, except: command) {
            refuse(L10n.text("{0} 已用于「{1}」。", shortcut.title, holder))
            return
        } else {
            shortcuts.set(shortcut, for: command)
        }
        stopRecording()
    }

    private func refuse(_ reason: String) {
        refusal = reason
        updateRows()
        NSSound.beep()
    }
}
