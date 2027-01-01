import AppKit
import Combine

extension Publisher where Failure == Never {
    @MainActor func observeChanges<Value: Equatable>(
        _ project: @escaping (Output) -> Value,
        apply: @escaping @MainActor (Value) -> Void
    ) -> AnyCancellable {
        map(project).removeDuplicates().sink { value in
            MainActor.assumeIsolated { apply(value) }
        }
    }
}

/// Leave tracking and the insertion indicator to NSTableView.
@MainActor final class TableDragHandle: NSImageView {
    override func resetCursorRects() {
        super.resetCursorRects()
        if isEnabled { addCursorRect(bounds, cursor: .openHand) }
    }

    func configure(title: String, id: String, enabled: Bool = true, reorderable: Bool = true) {
        image = NSImage(systemSymbolName: "line.3.horizontal", accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 12, weight: .medium))
        contentTintColor = .secondaryLabelColor
        isEnabled = enabled
        isHidden = !reorderable
        toolTip = L10n.text("拖动调整顺序，右键查看操作。")
        setAccessibilityElement(reorderable)
        setAccessibilityRole(.handle)
        setAccessibilityLabel(L10n.text("调整{value}的顺序", title))
        setAccessibilityIdentifier(id)
        widthAnchor.constraint(equalToConstant: 24).isActive = true
        heightAnchor.constraint(equalToConstant: 24).isActive = true
    }
}
