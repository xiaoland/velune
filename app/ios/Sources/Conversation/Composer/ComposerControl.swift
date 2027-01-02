import GameController
import UIKit

@MainActor
enum HardwareKeyboard {
    static var isConnected: Bool { GCKeyboard.coalesced != nil }
}

/// One control system for every composer action. Prominence is the only
/// intentional visual difference; shape, padding, symbol scale, vertical
/// metrics and the minimum touch target stay shared.
enum ComposerControlStyle {
    static let touchTarget: CGFloat = 44
    /// The capsule is drawn flatter than the area that takes the touch.
    static let visibleHeight: CGFloat = 34

    static func configuration(prominent: Bool = false) -> UIButton.Configuration {
        var configuration = prominent ? UIButton.Configuration.filled() : .gray()
        configuration.buttonSize = .medium
        configuration.cornerStyle = .capsule
        configuration.contentInsets = NSDirectionalEdgeInsets(top: 8, leading: 12, bottom: 8, trailing: 12)
        let inset = (touchTarget - visibleHeight) / 2
        configuration.background.backgroundInsets = NSDirectionalEdgeInsets(top: inset, leading: 0, bottom: inset, trailing: 0)
        configuration.imagePadding = 6
        configuration.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(scale: .medium)
        configuration.titleLineBreakMode = .byTruncatingTail
        return configuration
    }

    static func apply(to button: UIButton, prominent: Bool = false) {
        button.configuration = configuration(prominent: prominent)
        button.isPointerInteractionEnabled = true
        button.heightAnchor.constraint(greaterThanOrEqualToConstant: touchTarget).isActive = true
        button.widthAnchor.constraint(greaterThanOrEqualToConstant: touchTarget).isActive = true
    }
}

enum ComposerContextRing {
    static func image(fraction: Double, color: UIColor) -> UIImage {
        UIGraphicsImageRenderer(size: CGSize(width: 18, height: 18)).image { context in
            let ring = context.cgContext
            let center = CGPoint(x: 9, y: 9)
            let start = -CGFloat.pi / 2
            ring.setLineWidth(2)
            ring.setStrokeColor(UIColor.tertiaryLabel.cgColor)
            ring.strokeEllipse(in: CGRect(x: 2, y: 2, width: 14, height: 14))
            ring.setStrokeColor(color.cgColor)
            ring.setLineCap(.round)
            ring.addArc(center: center, radius: 7, startAngle: start, endAngle: start + 2 * .pi * min(fraction, 1), clockwise: false)
            ring.strokePath()
        }.withRenderingMode(.alwaysOriginal)
    }
}

/// Visibility is decided in one place so loading, read-only, disconnected,
/// running and queued states cannot each leave a different row of dead gray
/// buttons. Project and execution settings stay visible because their popovers
/// explain the current target even while sending is unavailable; Send stays as
/// the stable primary placeholder. Other controls appear only when they can
/// act or have content to inspect.
struct ComposerControlInput: Equatable {
    var canAttach = false
    var canUseMore = false
    var hasComposerContent = false
    var hasRetainedDrafts = false
    var showsSessionUsage = false
    var canStop = false
    var canSteer = false
    var connected = true
    var canDefer = false
    var canSubmit = false
}

struct ComposerControlVisibility: Equatable {
    var attachments = false
    var project = true
    var execution = true
    var more = false
    var sessionStatus = false
    var stop = false
    var sendMenu = false
    var send = true
    var sendEnabled = false
}

enum ComposerControlPresentation {
    static func resolve(_ input: ComposerControlInput) -> ComposerControlVisibility {
        ComposerControlVisibility(attachments: input.connected && input.canAttach,
                                  more: input.canUseMore && (input.hasComposerContent || input.hasRetainedDrafts),
                                  sessionStatus: input.showsSessionUsage,
                                  stop: (input.connected || input.canDefer) && input.canStop,
                                  sendMenu: input.connected && input.canSubmit && input.canSteer,
                                  sendEnabled: (input.connected || input.canDefer) && input.canSubmit)
    }
}
