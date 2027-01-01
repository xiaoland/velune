import SwiftUI

/// The "in progress" text effect shared with the Mac (DESIGN.md, 进行中的呈现): a
/// soft highlight sweeping left to right every 2 s over text at 45% opacity.
/// With Reduce Motion on, the text stays static in its secondary color.
private struct TranscriptShimmer: ViewModifier {
    let active: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if active && !reduceMotion {
            TimelineView(.animation) { context in
                let phase = context.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 2) / 2
                let center = -0.85 + 2.7 * phase
                let stop = { (offset: Double) in min(max(center + offset, 0), 1) }
                content.mask(LinearGradient(stops: [
                    .init(color: .black.opacity(0.45), location: stop(-0.15)),
                    .init(color: .black, location: stop(0)),
                    .init(color: .black.opacity(0.45), location: stop(0.15)),
                ], startPoint: .leading, endPoint: .trailing))
            }
        } else {
            content
        }
    }
}

extension View {
    func transcriptShimmer(_ active: Bool) -> some View { modifier(TranscriptShimmer(active: active)) }
}
