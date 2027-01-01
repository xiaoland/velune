import AppKit

@MainActor final class ComposerFooterView: NSStackView {
    private let choices = NSStackView()
    private let status = NSStackView()
    private var execution: ExecutionBarView?
    private var actions: ComposerActions?
    private(set) var isWrapped = false
    private let spacer = NSView()
    private var arranged = false

    func configure(execution: ExecutionBarView, actions: ComposerActions) {
        self.execution = execution
        self.actions = actions
        orientation = .vertical
        alignment = .width
        spacing = 5
        for row in [choices, status] {
            row.orientation = .horizontal
            row.alignment = .centerY
            row.spacing = 6
            row.detachesHiddenViews = true
            addArrangedSubview(row)
        }
        for view in [actions.attachment, execution.choicesView, actions.accessories] as [NSView] {
            choices.addArrangedSubview(view)
        }
        choices.setClippingResistancePriority(.required, for: .horizontal)
        execution.choicesView.setHuggingPriority(.required, for: .horizontal)
        execution.status.view.setHuggingPriority(.required, for: .horizontal)
        arrange()
    }

    func measure(width: CGFloat) -> CGFloat {
        let scale = AppearancePreferences.shared.values.uiScale
        let actionWidth = actions?.row.fittingSize.width ?? 0
        let shouldWrap = width < max(500 * scale, 380 * scale + actionWidth)
        if shouldWrap != isWrapped {
            isWrapped = shouldWrap
            arrange()
        }
        if isWrapped, let execution {
            let otherViews = choices.arrangedSubviews.filter { $0 !== execution.choicesView && !$0.isHidden }
            let reserved = otherViews.reduce(0) { $0 + $1.fittingSize.width + choices.spacing }
            execution.setWrappedWidth(max(0, width - reserved))
        } else {
            execution?.setWrappedWidth(nil)
        }
        let height = max(22, ceil(choices.fittingSize.height))
        return height + (isWrapped ? spacing + max(22, ceil(status.fittingSize.height)) : 0)
    }

    private func arrange() {
        guard let execution, let actions else { return }
        let destination = isWrapped ? status : choices
        let previous = isWrapped ? choices : status
        for view in [actions.issue, spacer, execution.status.view, actions.row] as [NSView] {
            if arranged { previous.removeArrangedSubview(view); view.removeFromSuperview() }
            destination.addArrangedSubview(view)
        }
        status.isHidden = !isWrapped
        arranged = true
    }
}
