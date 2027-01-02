import AppKit
import Combine

/// Suppress drawing without changing the title's measurement or accessibility name.
/// AppKit applies its own title color when the cell is disabled.
@MainActor class ActionFeedbackButtonCell: NSButtonCell {
    var hidesTitle = false

    override func drawTitle(_ title: NSAttributedString, withFrame frame: NSRect, in controlView: NSView) -> NSRect {
        guard !hidesTitle else { return .zero }
        return super.drawTitle(title, withFrame: frame, in: controlView)
    }
}

/// Shows working and completed states in the button's own space. Icon buttons swap the
/// image; text buttons hide the title behind a centered indicator, so the idle layout
/// and the width never change.
@MainActor final class ActionFeedbackSlot {
    private weak var button: NSButton?
    private var observation: AnyCancellable?
    private let showsIcon: Bool
    private var idleImage: NSImage?
    private var indicator: NSView?
    private var phase = ReloadFeedback.Phase.idle
    var isWorking: Bool { phase == .reading }

    init(button: NSButton) {
        self.button = button
        showsIcon = button.imagePosition == .imageOnly
        idleImage = button.image
    }

    func setIdleImage(_ image: NSImage?) {
        idleImage = image
        if phase == .idle { button?.image = image }
    }

    func observe(_ feedback: ReloadFeedback, render: @escaping (ReloadFeedback.Phase) -> Void) {
        observation = feedback.$phase.sink(receiveValue: render)
    }

    func show(_ next: ReloadFeedback.Phase) {
        guard phase != next, let button else { return }
        phase = next
        if !showsIcon, let cell = button.cell as? ActionFeedbackButtonCell {
            cell.hidesTitle = next != .idle
            button.needsDisplay = true
        }
        indicator?.removeFromSuperview()
        indicator = nil
        switch next {
        case .idle:
            if showsIcon {
                button.image = idleImage
            }
            return
        case .done:
            let check = NSImageView(image: NSImage(systemSymbolName: "checkmark", accessibilityDescription: L10n.text("已完成"))?
                .withSymbolConfiguration(.init(pointSize: 10, weight: .semibold)) ?? NSImage())
            indicator = check
        case .reading:
            let spinner = NSProgressIndicator(frame: .zero)
            spinner.style = .spinning
            spinner.controlSize = .small
            spinner.setAccessibilityElement(false)
            spinner.startAnimation(nil)
            indicator = spinner
        }
        if showsIcon {
            button.image = NSImage(size: idleImage?.size ?? NSSize(width: 14, height: 14))
        }
        guard let indicator else { return }
        indicator.translatesAutoresizingMaskIntoConstraints = false
        button.addSubview(indicator)
        NSLayoutConstraint.activate([
            indicator.centerXAnchor.constraint(equalTo: button.centerXAnchor),
            indicator.centerYAnchor.constraint(equalTo: button.centerYAnchor),
            indicator.widthAnchor.constraint(equalToConstant: 14),
            indicator.heightAnchor.constraint(equalToConstant: 14),
        ])
    }
}
