import SwiftUI

/// A disclosure line as the Mac draws one: a chevron, an optional status
/// symbol and a one-line secondary title from the leading edge, with any
/// trailing accessory at the far end. A nil `expanded` shows the label alone,
/// aligned with expandable ones.
struct TranscriptDisclosure<Trailing: View>: View {
    let title: String
    let symbol: String?
    let expanded: Binding<Bool>?
    /// The timeline's in-progress entry: a loading indicator replaces the chevron and the title shimmers.
    var live = false
    @ViewBuilder var trailing: () -> Trailing

    var body: some View {
        HStack(spacing: 8) {
            if let expanded {
                Button { expanded.wrappedValue.toggle() } label: { label }
                    .buttonStyle(.plain)
                    .quietHover()
                    .accessibilityValue(expanded.wrappedValue ? L10n.text("已展开") : L10n.text("已收起"))
            } else {
                label
            }
            trailing()
        }
        .font(.callout).foregroundStyle(.secondary)
    }

    private var label: some View {
        HStack(spacing: 6) {
            if live {
                ProgressView().controlSize(.mini).frame(width: 14).accessibilityHidden(true)
            } else {
                Image(systemName: "chevron.right").font(.caption.weight(.semibold))
                    .rotationEffect(.degrees(expanded?.wrappedValue == true ? 90 : 0))
                    .frame(width: 14)
                    .opacity(expanded == nil ? 0 : 1)
                    .accessibilityHidden(true)
                if let symbol { Image(systemName: symbol).imageScale(.small).accessibilityHidden(true) }
            }
            Text(title).lineLimit(1).transcriptShimmer(live)
        }
        .frame(maxWidth: .infinity, minHeight: 24, alignment: .leading)
        .contentShape(Rectangle())
    }
}

extension TranscriptDisclosure where Trailing == EmptyView {
    init(title: String, symbol: String?, expanded: Binding<Bool>?, live: Bool = false) {
        self.init(title: title, symbol: symbol, expanded: expanded, live: live) { EmptyView() }
    }
}
