import Combine
import UIKit

@MainActor
final class SidebarStatusBar: UIView {
    private struct Display: Equatable {
        var disconnected: Int
        var problemCount: Int
        var managing: Int
    }

    private let settingsButton = UIButton(type: .system)
    private let workspaceButton = UIButton(type: .system)
    private let problemButton = UIButton(type: .system)
    private let managementButton = UIButton(type: .system)
    private let controller: WorkspaceController
    private let problems = ProblemStore.shared
    private var subscriptions = Set<AnyCancellable>()
    private var display: Display?
    private var scheduled = false

    init(controller: WorkspaceController) {
        self.controller = controller
        super.init(frame: .zero)
        backgroundColor = .clear
        // Align with the list's disclosure column and center the controls in
        // one 44 pt row; the home indicator inset stays below, outside it.
        directionalLayoutMargins = .init(top: 0, leading: 20, bottom: 0, trailing: 16)
        settingsButton.isPointerInteractionEnabled = true
        settingsButton.contentHorizontalAlignment = .leading
        settingsButton.addAction(UIAction { [weak controller] _ in controller?.perform(.settings) }, for: .touchUpInside)
        settingsButton.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        problemButton.isPointerInteractionEnabled = true
        problemButton.addAction(UIAction { [weak controller] _ in controller?.perform(.problems) }, for: .touchUpInside)

        managementButton.isPointerInteractionEnabled = true
        managementButton.showsMenuAsPrimaryAction = true
        managementButton.menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak controller] complete in
            guard let lists = controller?.lists else { return complete([]) }
            // The remote browser reports affected IDs, not cancellable requests.
            let items: [UIMenuElement] = lists.visible.flatMap { browser in
                browser.writes.ids.sorted().map { id in
                    let title = browser.listed(id)?.conversation.title.localizedText ?? id
                    return UIAction(title: title, subtitle: lists.deviceName(browser.peer), attributes: .disabled) { _ in }
                }
            }
            complete(items)
        }])

        var workspace = UIButton.Configuration.plain()
        workspace.buttonSize = .small
        workspace.contentInsets = .zero
        workspace.image = UIImage(systemName: "rectangle.on.rectangle")
        workspace.preferredSymbolConfigurationForImage = .init(pointSize: 15)
        workspace.baseForegroundColor = .secondaryLabel
        workspaceButton.configuration = workspace
        workspaceButton.isPointerInteractionEnabled = true
        workspaceButton.accessibilityLabel = L10n.text("工作区")
        workspaceButton.showsMenuAsPrimaryAction = true
        workspaceButton.menu = UIMenu(title: L10n.text("工作区"), children: [UIDeferredMenuElement.uncached { [weak controller] complete in
            complete(controller?.namedWindowActions() ?? [])
        }])
        // Settings stays at the leading edge and takes the free width; the rest
        // form one trailing group, whichever of them are shown.
        settingsButton.setContentHuggingPriority(.fittingSizeLevel, for: .horizontal)
        for button in [workspaceButton, managementButton, problemButton] {
            button.setContentHuggingPriority(.required, for: .horizontal)
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        let buttons = UIStackView(arrangedSubviews: [settingsButton, managementButton, workspaceButton, problemButton])
        buttons.spacing = 16
        buttons.translatesAutoresizingMaskIntoConstraints = false
        addSubview(buttons)
        NSLayoutConstraint.activate([
            buttons.leadingAnchor.constraint(equalTo: layoutMarginsGuide.leadingAnchor),
            buttons.trailingAnchor.constraint(equalTo: layoutMarginsGuide.trailingAnchor),
            buttons.topAnchor.constraint(equalTo: topAnchor),
            buttons.bottomAnchor.constraint(equalTo: bottomAnchor),
            buttons.heightAnchor.constraint(equalToConstant: 44),
        ])
        controller.windowStore.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        controller.lists.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        problems.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscriptions)
        refresh()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.refresh()
        }
    }

    private func refresh() {
        let windowStore = controller.windowStore
        workspaceButton.accessibilityValue = windowStore.namedWindow?.name
        let shown = windowStore.filter.map { [$0] } ?? windowStore.directory.peers.map(\.peerId)
        let next = Display(disconnected: shown.count { !windowStore.directory.isConnected($0) }, problemCount: problems.pendingCount,
                           managing: controller.lists.visible.reduce(0) { $0 + $1.writes.ids.count })
        if display?.managing != next.managing {
            managementButton.isHidden = next.managing < 2
            if next.managing >= 2 {
                var configuration = UIButton.Configuration.plain()
                configuration.contentInsets = .zero
                configuration.showsActivityIndicator = true
                configuration.imagePadding = 4
                configuration.title = String(next.managing)
                managementButton.configuration = configuration
                managementButton.accessibilityLabel = L10n.text("正在整理 {value} 个会话", next.managing)
                managementButton.toolTip = managementButton.accessibilityLabel
            }
        }
        if display?.disconnected != next.disconnected {
            var configuration = UIButton.Configuration.plain()
            configuration.buttonSize = .small
            configuration.contentInsets = .zero
            configuration.image = UIImage(systemName: "gearshape")
            configuration.preferredSymbolConfigurationForImage = .init(pointSize: 15)
            configuration.imagePadding = 8
            configuration.baseForegroundColor = .secondaryLabel
            configuration.title = next.disconnected == 0 ? nil : L10n.text("{value} 台设备未连接", next.disconnected)
            configuration.titleLineBreakMode = .byTruncatingTail
            settingsButton.configuration = configuration
            settingsButton.accessibilityLabel = L10n.text("设置")
            settingsButton.accessibilityValue = configuration.title
        }
        if display?.problemCount != next.problemCount {
            problemButton.isHidden = next.problemCount == 0
            if next.problemCount > 0 {
                var configuration = UIButton.Configuration.plain()
                configuration.buttonSize = .small
                configuration.contentInsets = .zero
                configuration.title = String(next.problemCount)
                configuration.image = UIImage(systemName: "exclamationmark.triangle.fill")
                configuration.preferredSymbolConfigurationForImage = .init(pointSize: 13)
                configuration.imagePadding = 4
                configuration.baseForegroundColor = .systemOrange
                problemButton.configuration = configuration
                problemButton.accessibilityLabel = L10n.text("问题（{value}）", next.problemCount)
            }
        }
        display = next
    }
}
