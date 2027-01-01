import UIKit

/// Keeps pane views in a single hierarchy as splits are inserted or collapsed.
@MainActor
final class PaneGridView: UIView {
    var paneView: ((UUID) -> UIView?)?
    var grid: PaneLayout? {
        didSet {
            guard oldValue != grid else { return }
            resize = nil
            setNeedsLayout()
        }
    }
    var onResize: (([Int], [Double]) -> Void)?

    private struct DividerID: Hashable {
        let path: [Int]
        let index: Int
    }

    private final class Divider: UIView {
        let id: DividerID
        let line = UIView()
        var room: CGFloat = 0

        init(id: DividerID) {
            self.id = id
            super.init(frame: .zero)
            line.backgroundColor = .separator
            addSubview(line)
            accessibilityIdentifier = "pane-divider"
            accessibilityLabel = L10n.text("调整分屏大小")
        }
        required init?(coder: NSCoder) { fatalError() }
    }

    private struct Resize {
        let id: DividerID
        let initial: [Double]
        var fractions: [Double]
    }

    private var dividers: [DividerID: Divider] = [:]
    private var resize: Resize?

    override func layoutSubviews() {
        super.layoutSubviews()
        guard let grid else { return }
        var visible = Set<DividerID>()
        arrange(grid, in: bounds, path: [], visible: &visible)
        for id in Array(dividers.keys) where !visible.contains(id) {
            dividers.removeValue(forKey: id)?.removeFromSuperview()
        }
    }

    private func arrange(_ node: PaneLayout, in rect: CGRect, path: [Int], visible: inout Set<DividerID>) {
        switch node {
        case .pane(let id):
            paneView?(id)?.frame = rect
        case .split(let split):
            let horizontal = split.axis == .horizontal
            let length = horizontal ? rect.width : rect.height
            let thickness = min(1, length / CGFloat(split.children.count))
            let room = length - thickness * CGFloat(split.children.count - 1)
            let shares = resize.flatMap { $0.id.path == path ? $0.fractions : nil } ?? split.fractions
            var offset: CGFloat = 0
            for index in split.children.indices {
                let size = index == split.children.count - 1 ? max(0, length - offset) : room * shares[index]
                let child = horizontal
                    ? CGRect(x: rect.minX + offset, y: rect.minY, width: size, height: rect.height)
                    : CGRect(x: rect.minX, y: rect.minY + offset, width: rect.width, height: size)
                arrange(split.children[index], in: child, path: path + [index], visible: &visible)
                offset += size
                if index + 1 < split.children.count {
                    let id = DividerID(path: path, index: index)
                    let divider = dividers[id] ?? makeDivider(id)
                    divider.room = room
                    divider.frame = horizontal
                        ? CGRect(x: rect.minX + offset - 8, y: rect.minY, width: thickness + 16, height: rect.height)
                        : CGRect(x: rect.minX, y: rect.minY + offset - 8, width: rect.width, height: thickness + 16)
                    divider.line.frame = horizontal
                        ? CGRect(x: 8, y: 0, width: thickness, height: rect.height)
                        : CGRect(x: 0, y: 8, width: rect.width, height: thickness)
                    bringSubviewToFront(divider)
                    visible.insert(id)
                    offset += thickness
                }
            }
        }
    }

    private func makeDivider(_ id: DividerID) -> Divider {
        let divider = Divider(id: id)
        let pan = UIPanGestureRecognizer(target: self, action: #selector(dragDivider(_:)))
        let reset = UITapGestureRecognizer(target: self, action: #selector(resetDivider(_:)))
        reset.numberOfTapsRequired = 2
        divider.addGestureRecognizer(pan)
        divider.addGestureRecognizer(reset)
        dividers[id] = divider
        addSubview(divider)
        return divider
    }

    @objc private func dragDivider(_ gesture: UIPanGestureRecognizer) {
        guard let divider = gesture.view as? Divider, let split = grid?.split(at: divider.id.path) else { return }
        switch gesture.state {
        case .began:
            resize = Resize(id: divider.id, initial: split.fractions, fractions: split.fractions)
        case .changed, .ended:
            guard var resize, resize.id == divider.id, divider.room > 0 else { return }
            let translation = gesture.translation(in: self)
            let movement = (split.axis == .horizontal ? translation.x : translation.y) / divider.room
            let index = divider.id.index
            let pair = resize.initial[index] + resize.initial[index + 1]
            let minimum = min(240 / divider.room, pair / 2)
            resize.fractions[index] = min(max(resize.initial[index] + movement, minimum), pair - minimum)
            resize.fractions[index + 1] = pair - resize.fractions[index]
            self.resize = resize
            if gesture.state == .ended { onResize?(divider.id.path, resize.fractions); self.resize = nil }
            setNeedsLayout()
        case .cancelled, .failed:
            resize = nil
            setNeedsLayout()
        default: break
        }
    }

    @objc private func resetDivider(_ gesture: UITapGestureRecognizer) {
        guard let divider = gesture.view as? Divider, let split = grid?.split(at: divider.id.path) else { return }
        onResize?(divider.id.path, Array(repeating: 1, count: split.children.count))
    }
}
