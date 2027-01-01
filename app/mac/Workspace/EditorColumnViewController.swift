import AppKit
import Combine

@MainActor final class EditorColumnViewController: NSViewController {
    let panes: SplitPaneContainerViewController
    let bottom: DockAreaViewController
    private let model: ConversationWindowModel
    private var subscriptions = Set<AnyCancellable>()

    init(window: ConversationWindowModel, previewEmpty: Bool) {
        model = window
        panes = SplitPaneContainerViewController(window: window, previewEmpty: previewEmpty)
        bottom = DockAreaViewController(window: window, side: .bottom)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        addChild(panes)
        addChild(bottom)
        _ = panes.view
        let column = EditorColumnView(window: model, grid: panes.grid, bottom: bottom)
        view = column
        let dock = model.toolLayouts.map { ($0.tools(in: .bottom), $0.bottomHeight) }
            .removeDuplicates { $0.0 == $1.0 && $0.1 == $1.1 }
        let headerHeight = AppearancePreferences.shared.$values.map { PaneChrome.barHeight(for: $0) }.removeDuplicates()
        dock.combineLatest(model.$composerMinimumHeight.removeDuplicates(), headerHeight)
            .sink { values, composerMinimum, header in
                #if VELUNE_DEV_CHECKS
                ShellMotionUpdates.note(.editor)
                #endif
                let (tools, height) = values
                let minimum = tools.contains(.composer) ? max(composerMinimum, 100) : 100
                column.apply(bottom: !tools.isEmpty, height: height,
                             minimum: minimum + (tools.count > 1 ? header + PaneChrome.separatorHeight : 0))
            }.store(in: &subscriptions)
    }
}
