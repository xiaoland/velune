#if VELUNE_DEV_CHECKS
import AppKit

@MainActor func composerSlashChecks(directory: URL) {
    let fallback = DeviceStore.preview()
    let activeDevice = DeviceStore.preview(peerID: "slash-review-peer")
    let workspace = ConversationWindowModel(application: fallback, kind: .workspace)
    let original = workspace.openNewConversationTab(device: activeDevice)!
    for runtime in fallback.enabledRuntimeInstances { fallback.removePreviewAgent(runtime.id) }
    precondition(fallback.enabledRuntimeInstances.isEmpty && !activeDevice.enabledRuntimeInstances.isEmpty)
    let model = workspace.composer(for: original)
    var sent: [String] = []
    let composer = ComposerViewController(store: original.store, model: model, layout: workspace,
        send: { sent.append(model.text) }, steer: {}, submission: { .blocked }, resume: {})
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 220),
                          styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentViewController = composer
    let editor = composer.editor
    editor.sendMode = .returnSends
    let text = editor.textView
    precondition(window.makeFirstResponder(text))

    func put(_ value: String, caret: Int? = nil) {
        text.insertText(value, replacementRange: NSRange(location: 0, length: (text.string as NSString).length))
        text.setSelectedRange(NSRange(location: caret ?? value.utf16.count, length: 0))
        model.updateCompletion()
    }

    for invalid in ["a/b", "https://host/model", "草稿 /model/path", "/model.txt", "字,/model"] {
        put(invalid)
        precondition(model.completion == nil, "Path or URL produced a command suggestion: \(invalid)")
    }
    let resolve = model.resolveSlash
    put("前文 /model 尾", caret: 6)
    model.resolveSlash = { _ in { consume in consume() } }
    model.updateCompletion()
    precondition(model.completion?.range == NSRange(location: 3, length: 6), "Mid-draft command must cover only the token")
    precondition(model.completion?.items.contains(where: { $0.id == "model" }) == true)
    put("前文\n/")
    model.resolveSlash = { _ in { consume in consume() } }
    model.updateCompletion()
    precondition(model.completion?.items.contains(where: { $0.id == "side" || $0.id == "btw" }) == false)
    put("/side 问题", caret: 5)
    model.resolveSlash = { _ in { consume in consume() } }
    model.updateCompletion()
    precondition(model.completion?.items.contains(where: { $0.id == "side" }) == true)
    put("前文 /compact")
    model.resolveSlash = { _ in { consume in consume() } }
    model.updateCompletion()
    let enter = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                 windowNumber: window.windowNumber, context: nil,
                                 characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)!
    // Esc closes the menu; Return then sends the literal draft.
    let escape = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                  windowNumber: window.windowNumber, context: nil,
                                  characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false, keyCode: 53)!
    precondition(model.completion != nil)
    text.keyDown(with: escape)
    precondition(model.completion == nil)
    text.keyDown(with: enter)
    precondition(sent == ["前文 /compact"], "Return after Esc must send the literal draft")
    // Menu visible: Return runs the selected command and does not send.
    put("前文 /new 尾", caret: 7)
    model.resolveSlash = { _ in { consume in consume() } }
    model.updateCompletion()
    precondition(model.completion?.items.first.map { $0.id == "new" && $0.enabled } == true, "Expected enabled new selected: \(String(describing: model.completion?.items.map { ($0.id, $0.enabled) }))")
    text.keyDown(with: enter)
    precondition(sent.count == 1 && model.text == "前文  尾", "Return with the menu open must run the selected command, not send (sent \(sent), text \(model.text))")
    precondition(model.text == "前文  尾", "Command token must be removed and the rest kept")

    model.resolveSlash = resolve
    let attachment = directory.appendingPathComponent("keep.txt")
    try! Data().write(to: attachment)
    precondition(model.addAttachments([attachment]))
    put("前文 /new 尾", caret: 7)
    guard let row = model.completion?.items.firstIndex(where: { $0.id == "new" && $0.enabled }) else {
        fatalError("Missing available new-conversation action")
    }
    model.acceptCompletion(at: row)
    precondition(workspace.focused !== original && workspace.focused.store.device === activeDevice,
                 "Explicit /new must open a distinct draft on the active device even when the default has no agents")
    precondition(model.text == "前文  尾" && model.attachments == [attachment])
    precondition(text.selectedRange() == NSRange(location: 3, length: 0))
    FileHandle.standardError.write(Data("PASS Composer slash selection preserves draft and Return sends literal text\n".utf8))
}
#endif
