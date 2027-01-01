#if os(macOS)
import AppKit
#else
import UIKit
#endif

enum SideChatIcon {
    // List images can be centered by their full canvas. Reserve equal room
    // above and below the body so the tail can descend without lifting it.
    private static let size = CGSize(width: 15, height: 16)
    private static let body = CGRect(origin: .zero, size: size).insetBy(dx: 0, dy: 3.5)
    static let bodyMidY = body.midY

    #if os(macOS)
    @MainActor static let image: NSImage = {
        let image = NSImage(size: size, flipped: true) { _ in
            guard let context = NSGraphicsContext.current?.cgContext else { return false }
            draw(in: context)
            return true
        }
        image.isTemplate = true
        image.alignmentRect = body
        return image
    }()
    #else
    @MainActor static let image = UIGraphicsImageRenderer(size: size).image {
        draw(in: $0.cgContext)
    }.withRenderingMode(.alwaysTemplate)
    #endif

    // Leave gaps on straight edges only. The corners and tail need to stay
    // intact at sidebar size, even on a 1x display.
    private static func draw(in context: CGContext) {
        context.setLineWidth(1.15)
        context.setLineCap(.round)
        context.setLineJoin(.round)
        context.setStrokeColor(gray: 0, alpha: 1)
        context.move(to: CGPoint(x: 4.5, y: body.minY))
        context.addQuadCurve(to: CGPoint(x: 1.5, y: body.minY + 3), control: CGPoint(x: 1.5, y: body.minY))
        context.move(to: CGPoint(x: 6.8, y: body.minY))
        context.addLine(to: CGPoint(x: 8.2, y: body.minY))
        context.move(to: CGPoint(x: 10.5, y: body.minY))
        context.addQuadCurve(to: CGPoint(x: 13.5, y: body.minY + 3), control: CGPoint(x: 13.5, y: body.minY))
        context.move(to: CGPoint(x: 13.5, y: body.maxY - 3.25))
        context.addQuadCurve(to: CGPoint(x: 10.5, y: body.maxY), control: CGPoint(x: 13.5, y: body.maxY))
        context.move(to: CGPoint(x: 8, y: body.maxY))
        context.addLine(to: CGPoint(x: 7, y: body.maxY))
        context.addLine(to: CGPoint(x: 3.5, y: body.maxY + 2.25))
        context.addLine(to: CGPoint(x: 3.5, y: body.maxY - 0.1))
        context.addQuadCurve(to: CGPoint(x: 1.5, y: body.maxY - 3.25), control: CGPoint(x: 1.5, y: body.maxY - 0.5))
        context.strokePath()
    }
}
