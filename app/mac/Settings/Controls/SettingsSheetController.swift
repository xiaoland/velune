import AppKit

@MainActor
class SettingsSheetController: SettingsFormController {
    private let bar = NSStackView()
    private let header: String?
    var sectionBar: NSView? { nil }
    private(set) lazy var doneButton = cancelButton(L10n.text("完成")) { [weak self] in self?.dismiss?() }

    init(grouped: Bool = true, header: String? = nil) {
        self.header = header
        super.init(grouped: grouped)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let surface = SettingsSheetSurface(frame: NSRect(origin: .zero, size: preferredContentSize))
        let scroll = SettingsControls.scroll(form, inset: 16)
        let separator = NSBox()
        separator.boxType = .separator
        bar.orientation = .horizontal
        bar.alignment = .centerY
        bar.spacing = 8
        bar.edgeInsets = NSEdgeInsets(top: 12, left: 16, bottom: 12, right: 16)
        bar.setContentHuggingPriority(.required, for: .vertical)
        bar.setContentCompressionResistancePriority(.required, for: .vertical)
        for region in [scroll, separator, bar] {
            region.translatesAutoresizingMaskIntoConstraints = false
            surface.addSubview(region)
            NSLayoutConstraint.activate([
                region.leadingAnchor.constraint(equalTo: surface.leadingAnchor),
                region.trailingAnchor.constraint(equalTo: surface.trailingAnchor)
            ])
        }
        // Pages with immediate changes keep navigation above the scroll area.
        // Editors keep their cancel and submit actions below it.
        if let header {
            navigation(header)
            bar.heightAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
        }
        let top: NSView = header == nil ? scroll : bar
        let bottom: NSView = header == nil ? bar : scroll
        if let sectionBar {
            sectionBar.translatesAutoresizingMaskIntoConstraints = false
            surface.addSubview(sectionBar)
            NSLayoutConstraint.activate([
                sectionBar.leadingAnchor.constraint(equalTo: surface.leadingAnchor),
                sectionBar.trailingAnchor.constraint(equalTo: surface.trailingAnchor),
                sectionBar.topAnchor.constraint(equalTo: surface.topAnchor, constant: 14)
            ])
        }
        NSLayoutConstraint.activate([
            top.topAnchor.constraint(equalTo: sectionBar?.bottomAnchor ?? surface.topAnchor),
            top.bottomAnchor.constraint(equalTo: separator.topAnchor),
            separator.heightAnchor.constraint(equalToConstant: 1),
            separator.bottomAnchor.constraint(equalTo: bottom.topAnchor),
            bottom.bottomAnchor.constraint(equalTo: surface.bottomAnchor)
        ])
        view = surface
    }

    func navigation(_ title: String, back: NSButton? = nil) {
        let heading = ToolUI.heading(title)
        heading.setAccessibilityRole(.init(rawValue: "AXHeading"))
        actions(leading: [back, heading].compactMap { $0 }, trailing: [doneButton])
    }

    func actions(leading: [NSView] = [], trailing: [NSView]) {
        for child in bar.arrangedSubviews {
            bar.removeArrangedSubview(child)
            child.removeFromSuperview()
        }
        let spacer = NSView()
        spacer.setContentHuggingPriority(.fittingSizeCompression, for: .horizontal)
        for child in leading + [spacer] + trailing { bar.addArrangedSubview(child) }
    }

    func cancelButton(_ title: String = L10n.text("取消"), action: @escaping () -> Void) -> NSButton {
        let button = SettingsControls.button(title, action: action)
        button.keyEquivalent = "\u{1b}"
        return button
    }

    func primaryButton(_ title: String, action: @escaping () -> Void) -> NSButton {
        let button = SettingsControls.button(title, action: action)
        button.keyEquivalent = "\r"
        return button
    }

    func disable(_ control: NSControl, reason: String?) {
        ToolUI.availability(control, blocked: reason)
    }

    func waiting(_ message: String) -> NSView {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.startAnimation(nil)
        return ToolUI.row(spinner, SettingsControls.label(message, secondary: true))
    }
}


@MainActor
private final class SettingsSheetSurface: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
    }
}
