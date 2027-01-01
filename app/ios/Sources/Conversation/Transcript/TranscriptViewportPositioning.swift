import CoreGraphics

/// Distance between a row's top and the visual top of the transcript viewport.
func transcriptViewportDistance(itemY: CGFloat, contentOffsetY: CGFloat, topInset: CGFloat) -> CGFloat {
    itemY - (contentOffsetY + topInset)
}

/// Restore the same row at the same visual distance after a reflow, falling
/// back to the previous offset only when that row is no longer present.
func transcriptAnchoredContentOffset(itemY: CGFloat?, distance: CGFloat, fallbackOffset: CGFloat,
                                     minimumOffset: CGFloat, maximumOffset: CGFloat) -> CGFloat {
    let desired = itemY.map { $0 - distance + minimumOffset } ?? fallbackOffset
    return min(maximumOffset, max(minimumOffset, desired))
}
