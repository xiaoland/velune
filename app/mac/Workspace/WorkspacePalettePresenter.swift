import AppKit
import Combine

/// Lays the palette over the whole window. It is sized by the window alone, so it never pushes a split column wider.
@MainActor final class WorkspacePalettePresenter {
    private weak var root: NSSplitViewController?
    private weak var previousControl: NSView?
    private var overlay: PaletteDismissView?
    private var content: NSViewController?
    private var subscription: AnyCancellable?

    init(root: NSSplitViewController, model: ConversationWindowModel) {
        self.root = root
        subscription = model.$palette.removeDuplicates().sink { [weak self, weak model] mode in
            guard let model else { return }
            self?.show(mode, model: model)
        }
    }

    private func show(_ mode: PaletteMode?, model: ConversationWindowModel) {
        let window = root?.viewIfLoaded?.window
        if overlay == nil, mode != nil { previousControl = window?.focusedControl }
        let returning = overlay.map { window?.focusedControl?.isDescendant(of: $0) == true } ?? false
        overlay?.removeFromSuperview()
        overlay = nil
        content = nil
        guard let mode, let root else {
            // 在交还命令调用方之前结束临时焦点，后续命令可立即选择新目标。
            let detail = previousControl?.enclosingController(ConversationDetailViewController.self)
            if returning, detail == nil || detail?.tab === model.commandTab {
                window?.restoreFocus(to: previousControl)
            }
            previousControl = nil
            return
        }
        let view = PaletteDismissView()
        view.dismiss = { [weak model] in model?.closePalette() }
        // Subviews outside the arranged ones float above the columns.
        root.splitView.arrangesAllSubviews = false
        root.view.fill(with: view)
        let content = PaletteController(window: model, mode: mode)
        // Not a child controller: a split view controller turns every child into a column.
        let panel = content.view
        panel.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(panel)
        let shadow = NSShadow()
        shadow.shadowColor = .black.withAlphaComponent(0.3)
        shadow.shadowBlurRadius = 24
        shadow.shadowOffset = NSSize(width: 0, height: -8)
        panel.wantsLayer = true
        panel.shadow = shadow
        let width = panel.widthAnchor.constraint(equalToConstant: 580)
        // Below the priority at which a window holds its size, so a narrow window narrows the panel.
        width.priority = .dragThatCannotResizeWindow
        NSLayoutConstraint.activate([
            width,
            panel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            panel.topAnchor.constraint(equalTo: view.topAnchor, constant: 48),
            panel.bottomAnchor.constraint(lessThanOrEqualTo: view.bottomAnchor, constant: -8),
            panel.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 8),
            panel.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -8),
        ])
        self.content = content
        overlay = view
        window?.makeFirstResponder(content.input)
    }
}

@MainActor private final class PaletteDismissView: NSView {
    var dismiss: (() -> Void)?
    override func mouseDown(with event: NSEvent) { dismiss?() }
}
