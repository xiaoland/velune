import SwiftUI
import UIKit

/// Actionable lists use the system pointer's own highlight.
class WorkspacePointerCell: UICollectionViewListCell, UIPointerInteractionDelegate {
    override init(frame: CGRect) {
        super.init(frame: frame)
        addInteraction(UIPointerInteraction(delegate: self))
    }
    required init?(coder: NSCoder) { fatalError() }

    func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
        guard !accessibilityTraits.contains(.notEnabled) else { return nil }
        return UIPointerStyle(effect: .highlight(UITargetedPreview(view: self)))
    }
}

/// Hovering over the hosted transcript changes only its message action strip.
@MainActor @Observable
final class TranscriptPointerHover {
    var inside = false
}

extension EnvironmentValues {
    @Entry var transcriptPointerHover: TranscriptPointerHover? = nil
}

final class TranscriptPointerCell: UICollectionViewCell {
    let pointerHover = TranscriptPointerHover()

    override init(frame: CGRect) {
        super.init(frame: frame)
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(pointerMoved(_:)))
        hover.cancelsTouchesInView = false
        addGestureRecognizer(hover)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func prepareForReuse() {
        super.prepareForReuse()
        pointerHover.inside = false
    }

    @objc private func pointerMoved(_ gesture: UIHoverGestureRecognizer) {
        let inside = gesture.state == .began || gesture.state == .changed
        if pointerHover.inside != inside { pointerHover.inside = inside }
    }
}

extension UIButton.Configuration {
    /// Match the timestamp without shrinking the pointer and touch targets.
    static func messageAction(symbol: String) -> Self {
        var configuration = Self.plain()
        configuration.image = UIImage(systemName: symbol)
        configuration.preferredSymbolConfigurationForImage = .init(textStyle: .caption1, scale: .medium)
        configuration.baseForegroundColor = .secondaryLabel
        configuration.contentInsets = .zero
        return configuration
    }
}

/// Keep the existing hosted message layout while using native buttons inside it.
struct TranscriptPointerButton: UIViewRepresentable {
    let symbol: String
    let label: String
    let action: () -> Void

    final class Coordinator {
        var action: (() -> Void)?
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UIButton {
        let button = UIButton(type: .system)
        button.isPointerInteractionEnabled = true
        button.addAction(UIAction { [weak coordinator = context.coordinator] _ in coordinator?.action?() }, for: .touchUpInside)
        return button
    }

    func updateUIView(_ button: UIButton, context: Context) {
        button.configuration = .messageAction(symbol: symbol)
        button.accessibilityLabel = label
        context.coordinator.action = action
    }
}
