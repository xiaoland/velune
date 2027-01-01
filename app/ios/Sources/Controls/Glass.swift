import SwiftUI


extension View {
    @ViewBuilder func floatingSurface<S: Shape>(_ shape: S, interactive: Bool = false, dense: Bool = false) -> some View {
        if #available(iOS 26, *) {
            let glass: Glass = dense ? .regular.tint(Color(.systemBackground).opacity(0.82)) : .regular
            glassEffect(interactive ? glass.interactive() : glass, in: shape)
        } else {
            background(.bar, in: shape)
                .overlay(shape.stroke(Color(.separator).opacity(0.5), lineWidth: 0.5))
                .shadow(color: .black.opacity(0.08), radius: 12, y: 4)
        }
    }

    /// The shown tab of a pane: a fill, deeper in the focused pane. Tabs
    /// sit in the pane rather than float over it, and one glass tab alone
    /// reads as a stray button.
    func selectedTabSurface(focused: Bool) -> some View {
        background(Color(focused ? .secondarySystemFill : .quaternarySystemFill), in: Capsule())
    }

    @ViewBuilder func prominentGlassButton() -> some View {
        if #available(iOS 26, *) { buttonStyle(.glassProminent) } else { buttonStyle(.borderedProminent).buttonBorderShape(.capsule) }
    }

    @ViewBuilder func glassButton() -> some View {
        if #available(iOS 26, *) { buttonStyle(.glass) } else { buttonStyle(.bordered).buttonBorderShape(.capsule) }
    }
}

extension View {
    /// Floats controls along the bottom of scrolling content. On iPadOS 26
    /// the content fades under them as under the toolbar (the scroll edge
    /// effect), so text never reads through the glass; before, they take
    /// their own room.
    @ViewBuilder func floatingBottomBar<Bar: View>(@ViewBuilder _ bar: () -> Bar) -> some View {
        if #available(iOS 26, *) { safeAreaBar(edge: .bottom, spacing: 0, content: bar) }
        else { safeAreaInset(edge: .bottom, spacing: 0, content: bar) }
    }

    /// A hard scroll edge where a dense list meets a bar of controls: rows
    /// fade fully into the column's background before reaching the glass.
    @ViewBuilder func hardScrollEdge(_ edges: Edge.Set) -> some View {
        if #available(iOS 26, *) { scrollEdgeEffectStyle(.hard, for: edges) } else { self }
    }
}

/// Pointer hover for small icon buttons: a faint fill and a darker glyph. The
/// system highlight is a glass lens on iPadOS 26, and at icon size it warps
/// the glyph past reading.
private struct QuietHover<S: Shape>: ViewModifier {
    let shape: S
    @State private var hovered = false
    func body(content: Content) -> some View {
        content
            .foregroundStyle(hovered ? .primary : .secondary)
            .background(shape.fill(Color.primary.opacity(hovered ? 0.08 : 0)))
            .hoverEffectDisabled()
            .onHover { hovered = $0 }
    }
}

extension View {
    func quietHover<S: Shape>(_ shape: S) -> some View { modifier(QuietHover(shape: shape)) }
    func quietHover() -> some View { quietHover(RoundedRectangle(cornerRadius: 6, style: .continuous)) }
}
