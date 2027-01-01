import AppKit

/// Keeps the scroller floating over the content, so it never takes width from the rows.
/// AppKit rewrites `scrollerStyle` whenever the system preference or the pointing device changes.
@MainActor final class OverlayScrollView: NSScrollView {
    override init(frame: NSRect) {
        super.init(frame: frame)
        super.scrollerStyle = .overlay
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var scrollerStyle: NSScroller.Style {
        get { super.scrollerStyle }
        set { super.scrollerStyle = .overlay }
    }
}
