import AppKit

enum VeluneTheme {
    static func brandColor(dark: Bool, rightPiece: Bool) -> NSColor {
        let (red, green, blue): (CGFloat, CGFloat, CGFloat) = switch (dark, rightPiece) {
        case (false, false): (35, 38, 41)
        case (false, true): (115, 126, 137)
        case (true, false): (233, 237, 242)
        case (true, true): (157, 167, 179)
        }
        return NSColor(srgbRed: red / 255, green: green / 255, blue: blue / 255, alpha: 1)
    }
}
