import UIKit

/// Query controls live with the list. The dock supplies its title and actions.
@MainActor
final class SidebarDockControls: UIStackView {
    let search = UISearchTextField()
    static let createSymbol = "plus.message"
    let primary = ToolHeaderView.button(SidebarDockControls.createSymbol, label: L10n.text("新建会话"))
    let options = ToolHeaderView.button("line.3.horizontal.decrease", label: L10n.text("会话列表选项"))

    init(searchChanged: @escaping (String) -> Void, performPrimary: @escaping () -> Void) {
        super.init(frame: .zero)
        axis = .vertical
        setContentHuggingPriority(.required, for: .vertical)
        isLayoutMarginsRelativeArrangement = true
        directionalLayoutMargins = .init(top: 4, leading: 12, bottom: 6, trailing: 8)

        search.placeholder = L10n.text("搜索会话")
        search.clearButtonMode = .whileEditing
        search.accessibilityIdentifier = "dock-session-search"
        search.addAction(UIAction { [weak search] _ in
            guard let search, search.markedTextRange == nil else { return }
            searchChanged(search.text ?? "")
        }, for: .editingChanged)
        addArrangedSubview(search)

        primary.accessibilityIdentifier = "dock-session-primary"
        primary.addAction(UIAction { _ in performPrimary() }, for: .touchUpInside)
    }

    required init(coder: NSCoder) { fatalError() }

    static func filterImage(active: Bool) -> UIImage? {
        UIImage(systemName: active ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease")
    }

    func update(canCreate: Bool, selecting: Bool, filterValue: String?) {
        primary.isEnabled = selecting || canCreate
        primary.setImage(UIImage(systemName: selecting ? "checkmark" : Self.createSymbol), for: .normal)
        primary.accessibilityLabel = selecting ? L10n.text("完成") : L10n.text("新建会话")
        options.setImage(selecting ? UIImage(systemName: "ellipsis") : Self.filterImage(active: filterValue != nil), for: .normal)
        options.accessibilityLabel = selecting ? WorkspaceCommand.sidebarActions.title : L10n.text("会话列表选项")
        options.accessibilityValue = selecting ? nil : filterValue
        options.toolTip = options.accessibilityValue ?? options.accessibilityLabel
    }
}
