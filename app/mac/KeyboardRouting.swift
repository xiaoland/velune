import AppKit
import Carbon.HIToolbox
import Combine

extension NSEvent {
    func isBareKey(_ code: UInt16) -> Bool {
        type == .keyDown && keyCode == code && modifierFlags.isDisjoint(with: [.command, .control, .option, .shift])
    }
}

extension NSView {
    func enclosingController<T: NSViewController>(_ type: T.Type) -> T? {
        var responder = nextResponder
        while let current = responder, !(current is NSWindow) {
            if let controller = current as? T { return controller }
            responder = current.nextResponder
        }
        return nil
    }
}

extension NSWindow {
    // 字段编辑器由同一窗口的多个控件共用。记录和查找焦点时使用它当前服务的控件。
    var focusedControl: NSView? {
        if let editor = firstResponder as? NSTextView, editor.isFieldEditor {
            return editor.delegate as? NSView
        }
        return firstResponder as? NSView
    }

    func restoreFocus(to view: NSView?) {
        guard let view, view.window === self, !view.isHiddenOrHasHiddenAncestor else { return }
        if let transcript = view as? TranscriptDocumentView { transcript.controller?.focusFromKeyboard() }
        else { makeFirstResponder(view) }
    }
}

@MainActor enum KeyRouter {
    private static var escapeHandlers: [(id: UUID, handle: (NSWindow) -> Bool)] = []
    private static var monitor: Any?

    static func install() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            MainActor.assumeIsolated { route(event) } ? nil : event
        }
    }

    static func addEscapeHandler(_ handle: @escaping (NSWindow) -> Bool) -> UUID {
        let id = UUID()
        escapeHandlers.append((id, handle))
        return id
    }

    static func removeEscapeHandler(_ id: UUID) { escapeHandlers.removeAll { $0.id == id } }

    static func route(_ event: NSEvent) -> Bool {
        guard let window = event.window ?? NSApp.keyWindow, NSApp.modalWindow == nil else { return false }
        if routeZoomInAlias(event) { return true }
        guard window.sheetParent == nil else { return false }
        guard event.keyCode == 53, event.modifierFlags.intersection(.deviceIndependentFlagsMask).isDisjoint(with: [.command, .control, .option, .shift]) else { return false }
        if let text = window.firstResponder as? NSTextView, text.hasMarkedText() || text.isFieldEditor {
            text.keyDown(with: event)
            return true
        }
        for handler in escapeHandlers.reversed() where handler.handle(window) { return true }
        // 在菜单的“停止”快捷键之前，仅允许收件窗口当前输入框关闭自己的补全。
        guard let input = window.firstResponder as? ComposerTextView else { return false }
        return input.coordinator?.model.completionKey(event) == true
    }

    static func routeZoomInAlias(_ event: NSEvent) -> Bool {
        guard event.charactersIgnoringModifiers == "=",
              event.modifierFlags.intersection([.command, .shift, .option, .control]) == .command,
              KeyboardShortcutSettings.shared.usesZoomInAlias,
              ShortcutCommand.zoomIn.canPerformZoom else { return false }
        ShortcutCommand.zoomIn.performZoom()
        return true
    }
}

@MainActor final class GlobalHotKeys: ObservableObject {
    static let shared = GlobalHotKeys()
    static let commands: [ShortcutCommand] = [.globalShow, .globalNewConversation]
    @Published private(set) var failed: Set<ShortcutCommand> = []
    private var registered: [EventHotKeyRef] = []
    private var handler: EventHandlerRef?
    private var subscription: AnyCancellable?

    func start() {
        guard subscription == nil else { return }
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
            var id = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
            let index = Int(id.id)
            DispatchQueue.main.async { if GlobalHotKeys.commands.indices.contains(index) { GlobalHotKeys.perform(GlobalHotKeys.commands[index]) } }
            return noErr
        }, 1, &spec, nil, &handler)
        subscription = KeyboardShortcutSettings.shared.$changed.sink { [weak self] _ in
            DispatchQueue.main.async { self?.sync() }
        }
    }

    private func sync() {
        for ref in registered { UnregisterEventHotKey(ref) }
        registered = []
        // 开发实例默认不注册全局快捷键，免得和日常版抢同一组键；测试时用 VELUNE_DEV_GLOBAL_HOTKEYS=1 打开。
        if (try? MacExecutionContext.application())?.isDevelopment == true,
           ProcessInfo.processInfo.environment["VELUNE_DEV_GLOBAL_HOTKEYS"] != "1" {
            if !failed.isEmpty { failed = [] }
            return
        }
        var failures: Set<ShortcutCommand> = []
        for (index, command) in Self.commands.enumerated() {
            guard let shortcut = KeyboardShortcutSettings.shared.shortcut(command) else { continue }
            var ref: EventHotKeyRef?
            let id = EventHotKeyID(signature: OSType(0x564C_4E45), id: UInt32(index))
            if let code = shortcut.virtualKeyCode,
               RegisterEventHotKey(UInt32(code), shortcut.carbonModifiers, id, GetApplicationEventTarget(), 0, &ref) == noErr, let ref {
                registered.append(ref)
            } else {
                failures.insert(command)
            }
        }
        if failed != failures { failed = failures }
    }

    private static func perform(_ command: ShortcutCommand) {
        NSApp.activate()
        let window = NSApp.orderedWindows.first(where: ConversationWindowModel.isConversationWindow)
        window?.makeKeyAndOrderFront(nil)
        guard command == .globalNewConversation, let model = ConversationWindowModel.owning(window: window) ?? ConversationWindowModel.liveWindows.first else { return }
        model.perform(.newConversation)
        model.composer(for: model.focused).focusWhenShown()
    }
}

extension Shortcut {
    var virtualKeyCode: UInt16? {
        if let code = Self.code(named: key) { return code }
        guard let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
              let pointer = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) else { return nil }
        let data = Unmanaged<CFData>.fromOpaque(pointer).takeUnretainedValue() as Data
        return data.withUnsafeBytes { bytes -> UInt16? in
            guard let layout = bytes.bindMemory(to: UCKeyboardLayout.self).baseAddress else { return nil }
            for code in UInt16(0)...127 {
                var dead: UInt32 = 0
                var length = 0
                var characters = [UniChar](repeating: 0, count: 4)
                let status = UCKeyTranslate(layout, code, UInt16(kUCKeyActionDisplay), 0, UInt32(LMGetKbdType()), OptionBits(kUCKeyTranslateNoDeadKeysBit), &dead, characters.count, &length, &characters)
                if status == noErr, length > 0, String(utf16CodeUnits: characters, count: length).lowercased() == key { return code }
            }
            return nil
        }
    }

    var carbonModifiers: UInt32 {
        var value: UInt32 = 0
        if modifiers.contains(.command) { value |= UInt32(cmdKey) }
        if modifiers.contains(.shift) { value |= UInt32(shiftKey) }
        if modifiers.contains(.option) { value |= UInt32(optionKey) }
        if modifiers.contains(.control) { value |= UInt32(controlKey) }
        return value
    }
}
