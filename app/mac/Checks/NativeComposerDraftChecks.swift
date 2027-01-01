#if VELUNE_DEV_CHECKS
import AppKit
import SQLite3

/// Changes the draft the way Codex desktop does, with nil for a sent or cleared one.
private func writeCodexDraft(_ text: String?) {
    let resources = ProcessInfo.processInfo.environment["VELUNE_CHECK_WINDOW_RESOURCES"]!
    let drafts = text.map { ["local:00000000-0000-7000-8000-000000000040": ["prompt": $0]] } ?? [:]
    let json = String(decoding: try! JSONEncoder().encode(drafts), as: UTF8.self)
    var database: OpaquePointer?
    precondition(sqlite3_open(resources + "/.codex-global-state.sqlite", &database) == SQLITE_OK)
    precondition(sqlite3_exec(database, "UPDATE settings SET value = '\(json)'", nil, nil, nil) == SQLITE_OK)
    sqlite3_close(database)
}

@MainActor func checkNativeComposerDraft(_ layout: ConversationWindowModel) {
    let tab = layout.focused
    let store = tab.store
    let inputs = store.device.composerInputs
    func wait(_ message: String, _ ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(5)
        while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(ready(), message)
    }
    wait("合成会话的 Velune 草稿已完成关联") {
        let input = layout.composer(for: tab)
        return store.loadedConversationID.flatMap(inputs.inputID(for:)) == input.id
            && inputs.issue(for: input.id, in: store.loadedConversationID) == nil
    }
    let input = layout.composer(for: tab)
    let host = NSWindow(contentRect: .init(x: 0, y: 0, width: 700, height: 250),
                        styleMask: .borderless, backing: .buffered, defer: false)
    let composer = ComposerViewController(store: store, model: input, layout: layout,
        send: {}, steer: {}, submission: { ComposerContext(tab: tab, model: input).submission() },
        resume: {}, inputTab: tab)
    host.contentViewController = composer
    composer.refresh()
    wait("核心已经带入未打开会话的 Codex 草稿") { input.text == "离屏 Codex 原生草稿" && inputs.isCodexDraft(input.id) }
    writeCodexDraft("在 Codex 里改过")
    wait("未改动的草稿跟随 Codex 更新") { input.text == "在 Codex 里改过" && inputs.isCodexDraft(input.id) }
    writeCodexDraft(nil)
    wait("Codex 发出草稿后，未改动的副本一起清空") { input.text.isEmpty && !inputs.isCodexDraft(input.id) }
    input.fillIfEmpty("在 Velune 里写的", attachments: [])
    writeCodexDraft("Codex 的另一份草稿")
    RunLoop.main.run(until: Date().addingTimeInterval(4))
    precondition(input.text == "在 Velune 里写的", "Codex 草稿不能替换用户在 Velune 写的内容")
    input.captureDraft().clearIfUnchanged()
    writeCodexDraft("Codex 清空后的新稿")
    wait("输入框清空后恢复 Codex 的新草稿") { input.text == "Codex 清空后的新稿" && inputs.isCodexDraft(input.id) }
    composer.refresh()
    let row = composer.view.subviews.compactMap { $0 as? NSStackView }.first {
        !$0.isHidden && $0.arrangedSubviews.contains {
            ($0 as? NSTextField)?.stringValue == L10n.text("来自 Codex 的草稿")
        }
    }
    guard let row, let clear = row.arrangedSubviews.compactMap({ $0 as? NSButton }).first else {
        preconditionFailure("已恢复的原生草稿应显示来源和清除按钮")
    }
    precondition(clear.isEnabled && clear.title == L10n.text("清除草稿"))
    clear.performClick(nil)
    wait("清除操作应当一步清空输入") { input.text.isEmpty && !inputs.isCodexDraft(input.id) }

    host.contentViewController = nil
    host.contentViewController = composer
    RunLoop.main.run(until: Date().addingTimeInterval(4))
    precondition(input.text.isEmpty, "再次打开后同一份原生草稿不能复现")
    FileHandle.standardError.write(Data("PASS native draft: asynchronous restore, follows Codex until edited, Velune edit wins, source and clear, reopen suppression\n".utf8))
}
#endif
