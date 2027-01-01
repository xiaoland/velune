import AppKit

/// Shared "pressed, work in flight" chrome for fixed-size symbol buttons:
/// the symbol makes way for a centered spinner without resizing the button.
/// The button stays image-only: hiding the image would reveal its title, which AppKit defaults to "Button".
@MainActor final class WorkingSpinnerSlot {
    private(set) var spinner: NSProgressIndicator?
    private var idleImage: NSImage?

    var isWorking: Bool { spinner != nil }

    func setWorking(_ working: Bool, in button: NSButton) {
        guard working != (spinner != nil) else { return }
        if working {
            idleImage = button.image
            button.image = NSImage(size: idleImage?.size ?? NSSize(width: 14, height: 14))
            let spinner = NSProgressIndicator()
            spinner.style = .spinning
            spinner.controlSize = .small
            spinner.setAccessibilityElement(false)
            spinner.translatesAutoresizingMaskIntoConstraints = false
            button.addSubview(spinner)
            NSLayoutConstraint.activate([
                spinner.centerXAnchor.constraint(equalTo: button.centerXAnchor),
                spinner.centerYAnchor.constraint(equalTo: button.centerYAnchor),
            ])
            spinner.startAnimation(nil)
            self.spinner = spinner
        } else {
            spinner?.removeFromSuperview()
            spinner = nil
            button.image = idleImage
            idleImage = nil
        }
    }
}
