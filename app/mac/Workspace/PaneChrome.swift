import AppKit
import Combine

enum PaneChrome {
    static var barHeight: CGFloat { barHeight(for: AppearancePreferences.rendering.read()) }
    static func barHeight(for appearance: AppearanceValues) -> CGFloat { (28 * appearance.zoomScale).rounded() }
    static let separatorHeight: CGFloat = 1
}

@MainActor class PaneHeaderView: NSView {
    let body = NSView()
    private var appearanceWatch: AnyCancellable?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        body.translatesAutoresizingMaskIntoConstraints = false
        addSubview(body)
        let height = heightAnchor.constraint(equalToConstant: PaneChrome.barHeight + PaneChrome.separatorHeight)
        NSLayoutConstraint.activate([
            height,
            body.leadingAnchor.constraint(equalTo: leadingAnchor),
            body.trailingAnchor.constraint(equalTo: trailingAnchor),
            body.topAnchor.constraint(equalTo: topAnchor),
            body.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -PaneChrome.separatorHeight),
        ])
        appearanceWatch = AppearancePreferences.shared.$values.sink { values in
            height.constant = PaneChrome.barHeight(for: values) + PaneChrome.separatorHeight
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var isOpaque: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        let inherited = effectiveAppearance
        // Resolve the same solid colors even when a pane inherits vibrancy.
        let name = inherited.bestMatch(from: [.aqua, .darkAqua, .accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua])
        let solidAppearance = name.flatMap(NSAppearance.init(named:)) ?? inherited
        solidAppearance.performAsCurrentDrawingAppearance {
            NSColor.windowBackgroundColor.setFill()
            dirtyRect.fill()
            let separator = NSRect(x: bounds.minX, y: bounds.minY, width: bounds.width, height: PaneChrome.separatorHeight)
            NSColor.separatorColor.setFill()
            separator.intersection(dirtyRect).fill(using: .sourceOver)
        }
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }
}
