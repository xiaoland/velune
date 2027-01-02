import AppKit

@MainActor final class TranscriptNavigationControls: NSVisualEffectView {
    let outline = NSButton()
    let bottom = TranscriptNavigationButton()
    private let spinner = NavigationSpinner()
    private var appliedState: TranscriptBottomNavigation?
    private var appliedLoading = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        material = .popover
        blendingMode = .withinWindow
        wantsLayer = true
        layer?.cornerRadius = 8
        layer?.masksToBounds = true

        outline.image = NSImage(systemSymbolName: "list.bullet", accessibilityDescription: L10n.text("会话大纲"))
        outline.toolTip = L10n.text("会话大纲")
        outline.setAccessibilityLabel(L10n.text("会话大纲"))
        outline.setAccessibilityIdentifier("transcript-outline")
        bottom.setAccessibilityIdentifier("transcript-bottom-navigation")
        let separator = NSBox()
        separator.boxType = .separator
        let stack = NSStackView(views: [outline, separator, bottom])
        stack.orientation = .horizontal
        stack.alignment = .centerY
        stack.spacing = 0
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        for button in [outline, bottom] {
            button.bezelStyle = .accessoryBarAction
            button.isBordered = false
            button.imagePosition = .imageOnly
            button.widthAnchor.constraint(equalToConstant: 34).isActive = true
            button.heightAnchor.constraint(equalTo: button.widthAnchor).isActive = true
        }
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            separator.widthAnchor.constraint(equalToConstant: 1),
            separator.heightAnchor.constraint(equalToConstant: 20),
        ])
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isDisplayedWhenStopped = false
        spinner.setAccessibilityElement(false)
        spinner.translatesAutoresizingMaskIntoConstraints = false
        bottom.addSubview(spinner)
        NSLayoutConstraint.activate([
            spinner.centerXAnchor.constraint(equalTo: bottom.centerXAnchor),
            spinner.centerYAnchor.constraint(equalTo: bottom.centerYAnchor),
            spinner.widthAnchor.constraint(equalToConstant: 16),
            spinner.heightAnchor.constraint(equalTo: spinner.widthAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func apply(_ next: TranscriptBottomNavigation, canGoPrevious: Bool) {
        bottom.isEnabled = next.action == .bottom || canGoPrevious
        let animatedLoading = !isHidden && next.icon == .loading && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        bottom.toolTip = next.label
        bottom.setAccessibilityLabel(next.label)
        let symbol: String? = switch next.icon {
        case .down: "arrow.down"
        case .up: "arrow.up"
        case .loading: animatedLoading ? nil : "circle.dotted"
        }
        if appliedState != next || appliedLoading != animatedLoading {
            bottom.image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: next.label) }
        }
        if appliedLoading != animatedLoading {
            if animatedLoading { spinner.startAnimation(nil) }
            else { spinner.stopAnimation(nil) }
        }
        appliedState = next
        appliedLoading = animatedLoading
    }
}

@MainActor final class TranscriptNavigationButton: NSButton {
    private(set) var hovered = false
    var presentationChanged: (() -> Void)?
    private lazy var hover = HoverTracking(self) { [weak self] inside in
        self?.hovered = inside
        self?.presentationChanged?()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        hover.update()
    }

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted { DispatchQueue.main.async { [weak self] in self?.presentationChanged?() } }
        return accepted
    }

    override func resignFirstResponder() -> Bool {
        let accepted = super.resignFirstResponder()
        if accepted { DispatchQueue.main.async { [weak self] in self?.presentationChanged?() } }
        return accepted
    }
}

/// The visual activity indicator must leave the whole native button clickable.
@MainActor private final class NavigationSpinner: NSProgressIndicator {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}
