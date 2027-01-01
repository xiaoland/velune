import AppKit

@MainActor enum SessionListBranch {
    static func draw(_ node: ConversationForkTree.Node, in bounds: NSRect, midline: CGFloat,
                     textBottom: CGFloat, emphasized: Bool) {
        guard node.depth > 0 || node.isExpanded else { return }
        let limit = ConversationForkTree.maxVisualDepth
        let depth = min(node.depth, limit)
        let path = NSBezierPath()
        path.lineWidth = 1
        func trunk(_ level: Int) -> CGFloat {
            ConversationListLayout.textLeading + CGFloat(level) * ConversationListLayout.branchStep(for: bounds.width) + 3.5
        }
        func vertical(_ level: Int, from top: CGFloat = 0) {
            let x = trunk(level)
            path.move(to: NSPoint(x: x, y: top))
            path.line(to: NSPoint(x: x, y: bounds.height))
        }

        for (level, continues) in node.ancestorContinuations.enumerated() where continues {
            vertical(level)
        }
        if depth > 0 {
            let x = trunk(depth - 1)
            let y = floor(midline) + 0.5
            if node.continuesBelow {
                vertical(depth - 1)
                path.move(to: NSPoint(x: x, y: y))
            } else {
                path.move(to: NSPoint(x: x, y: 0))
                path.line(to: NSPoint(x: x, y: y - 4))
                path.curve(to: NSPoint(x: x + 4, y: y), controlPoint1: NSPoint(x: x, y: y - 1.8),
                           controlPoint2: NSPoint(x: x + 1.8, y: y))
            }
            path.line(to: NSPoint(x: trunk(depth) - 6.5, y: y))
        }
        if node.isExpanded && depth < limit { vertical(depth, from: textBottom + 1) }
        let color = emphasized ? NSColor.selectedMenuItemTextColor.withAlphaComponent(0.75)
                               : NSColor.labelColor.withAlphaComponent(0.40)
        color.setStroke()
        path.stroke()
    }
}
