import AppKit

/// AppKit positions these titles at the baseline for their system control
/// size. Center the extra cap height when Settings uses a different font size.
@MainActor private func centeredTitleFrame(_ frame: NSRect, cell: NSCell, in view: NSView) -> NSRect {
    guard let font = cell.font else { return frame }
    let standard = NSFont.systemFont(ofSize: NSFont.systemFontSize(for: cell.controlSize))
    let offset = (font.capHeight - standard.capHeight) / 2
    return frame.offsetBy(dx: 0, dy: view.isFlipped ? offset : -offset)
}

@MainActor final class SettingsButton: ToolButton {
    override class var cellClass: AnyClass? {
        get { SettingsButtonTitleCell.self }
        set { super.cellClass = newValue }
    }
}

@MainActor private final class SettingsButtonTitleCell: ActionFeedbackButtonCell {
    override func drawTitle(_ title: NSAttributedString, withFrame frame: NSRect, in controlView: NSView) -> NSRect {
        super.drawTitle(title, withFrame: centeredTitleFrame(frame, cell: self, in: controlView), in: controlView)
    }
}

@MainActor final class SettingsPicker: ToolPicker {
    override class var cellClass: AnyClass? {
        get { SettingsPopupTitleCell.self }
        set { super.cellClass = newValue }
    }
}

@MainActor final class SettingsPopUpButton: NSPopUpButton {
    override class var cellClass: AnyClass? {
        get { SettingsPopupTitleCell.self }
        set { super.cellClass = newValue }
    }
}

@MainActor private final class SettingsPopupTitleCell: NSPopUpButtonCell {
    override func drawTitle(withFrame frame: NSRect, in controlView: NSView) {
        super.drawTitle(withFrame: centeredTitleFrame(frame, cell: self, in: controlView), in: controlView)
    }
}

@MainActor final class SettingsSegmentTitleCell: NSSegmentedCell {
    override func drawSegment(_ segment: Int, inFrame frame: NSRect, with controlView: NSView) {
        super.drawSegment(segment, inFrame: centeredTitleFrame(frame, cell: self, in: controlView), with: controlView)
    }
}
