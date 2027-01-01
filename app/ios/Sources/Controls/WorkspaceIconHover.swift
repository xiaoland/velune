import UIKit

extension UIButton {
    /// Leave the full touch target intact. The pointer tint fits inside
    /// the icon's square, even in a compressed split or a taller header.
    func useWorkspaceIconHover() {
        pointerStyleProvider = { button, _, _ in
            guard button.isEnabled else { return nil }
            return UIPointerStyle(effect: button.workspaceIconHover)
        }
    }

    var workspaceIconHover: UIPointerEffect {
        let side = min(34, bounds.width, bounds.height)
        let square = CGRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
        return workspaceHover(in: square, radius: 7)
    }
}

extension UIView {
    /// A native tint without the enlarged lens of the default button highlight.
    func workspaceHover(in rect: CGRect, radius: CGFloat) -> UIPointerEffect {
        let parameters = UIPreviewParameters()
        parameters.visiblePath = UIBezierPath(roundedRect: rect, cornerRadius: radius)
        let preview = UITargetedPreview(view: self, parameters: parameters)
        return .hover(preview, prefersScaledContent: false)
    }
}
