import AppKit
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

struct TranscriptBottomNavigation: Equatable {
    enum Action: Equatable { case bottom, previousMessage }
    enum Icon: Equatable { case down, up, loading }

    let action: Action
    let icon: Icon

    static func state(running: Bool, atBottom: Bool, hovered: Bool) -> Self {
        Self(action: atBottom ? .previousMessage : .bottom,
             icon: running && !hovered ? .loading : (atBottom ? .up : .down))
    }

    var label: String {
        switch action {
        case .bottom: L10n.text("回到底部")
        case .previousMessage: L10n.text("前往上一条消息底部")
        }
    }
}

extension TranscriptTableController {
    /// The first outline message around the current reading position is a real user row.
    var outlineReadingID: String? {
        guard let scroll, let index = row(at: scroll.contentView.bounds.minY) else { return nil }
        func user(_ index: Int) -> Bool {
            if case .message(let row) = entries[index] { return row.message.role == .user }
            return false
        }
        return entries.indices.prefix(index + 1).last(where: user).map { entries[$0].id }
            ?? entries.indices.first(where: user).map { entries[$0].id }
    }

    private func messageBottom(_ index: Int) -> CGFloat {
        let bubble = currentLayout(index)?.elements.compactMap { element -> CGFloat? in
            if case .bubble(let frame) = element { return frame.maxY }
            return nil
        }.last
        return offsets[index] + (bubble ?? heights[index])
    }

    var previousMessageIndex: Int? {
        guard let scroll, let index = row(at: scroll.contentView.bounds.minY) else { return nil }
        let top = scroll.contentView.bounds.minY
        return entries.indices.prefix(index + 1).reversed().first { index in
            guard case .message(let row) = entries[index], workChildParents[row.id] == nil,
                  row.message.role == .user || row.message.role == .assistant else { return false }
            return messageBottom(index) < top
        }
    }

    var canGoToPreviousMessage: Bool {
        previousMessageIndex != nil || input?.olderHistory?.enabled == true
            || previousMessagePending
    }

    func goToPreviousMessage() {
        finishTransition()
        guard canGoToPreviousMessage else { return }
        dockMotionAnchor = nil
        setFollowing(false)
        previousMessagePending = true
        continuePreviousMessage(userRequested: true)
    }

    func continuePreviousMessage(userRequested: Bool = false) {
        guard previousMessagePending else { return }
        if let index = previousMessageIndex {
            previousMessagePending = false
            scrollTo(entries[index].id, alignBottom: true, bottomFraction: 1 / 3)
            loadOlderNearTop()
        } else if let older = input?.olderHistory {
            if older.enabled && (older.automatic || userRequested) {
                loadOlderHistory()
            } else if !older.automatic {
                previousMessagePending = false
            }
        } else {
            previousMessagePending = false
        }
    }
}
