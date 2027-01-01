import AppKit
import Combine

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

    /// A title assigned while the indicator is up must stay hidden until it leaves.
    func hideTitleIfNeeded() {
        guard phase != .idle, !showsIcon, let button else { return }
        let title = NSMutableAttributedString(attributedString: button.attributedTitle)
        title.addAttribute(.foregroundColor, value: NSColor.clear, range: NSRange(location: 0, length: title.length))
        button.attributedTitle = title
    }

    func show(_ next: ReloadFeedback.Phase) {
        guard phase != next, let button else { return }
        phase = next
        indicator?.removeFromSuperview()
        indicator = nil
        switch next {
        case .idle:
            if showsIcon {
                button.image = idleImage
            } else {
                let title = button.title
                button.title = title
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
        } else {
            hideTitleIfNeeded()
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
