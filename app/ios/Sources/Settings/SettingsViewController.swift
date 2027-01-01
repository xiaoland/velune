import Combine
import UIKit

extension UIViewController {
    func addSettingsDoneButton(_ close: @escaping () -> Void) {
        let done = UIBarButtonItem.done(UIAction { _ in close() })
        navigationItem.rightBarButtonItems = [done] + (navigationItem.rightBarButtonItems ?? [])
    }
}

extension UIBarButtonItem {
    // System Done and Cancel are titled in the device language; these follow the in-app language.
    static func done(_ action: UIAction) -> UIBarButtonItem {
        let item = UIBarButtonItem(title: L10n.text("完成"), image: nil, primaryAction: action, menu: nil)
        item.style = .done
        return item
    }

    static func cancel(_ action: UIAction) -> UIBarButtonItem {
        UIBarButtonItem(title: L10n.text("取消"), image: nil, primaryAction: action, menu: nil)
    }
}

final class SettingsViewController: UISplitViewController, UISplitViewControllerDelegate {
    fileprivate enum Category: String, CaseIterable {
        case general, conversation, library, shortcuts, devices

        var title: String {
            switch self {
            case .general: L10n.text("通用")
            case .conversation: L10n.text("会话")
            case .library: L10n.text("资源库")
            case .shortcuts: L10n.text("快捷键")
            case .devices: L10n.text("设备")
            }
        }

        var symbol: String {
            switch self {
            case .general: "gearshape"
            case .conversation: "bubble.left.and.text.bubble.right"
            case .library: "books.vertical"
            case .shortcuts: "keyboard"
            case .devices: "laptopcomputer.and.iphone"
            }
        }
    }

    private let windowStore: WindowStore
    private let finish: () -> Void
    private lazy var close: () -> Void = { [weak self] in self?.requestClose() }
    private var libraryNavigation: UINavigationController?
    private let browsers: DeviceLists?
    private let initialDestination: WorkspaceCommand
    /// One per Settings window: unsaved edits survive switching pages and never cross devices.
    private lazy var library = LibraryService(client: windowStore.client, directory: windowStore.directory)

    init(windowStore: WindowStore, destination: WorkspaceCommand, browsers: DeviceLists? = nil, close: @escaping () -> Void) {
        self.windowStore = windowStore
        finish = close
        self.browsers = browsers
        initialDestination = destination
        super.init(style: .doubleColumn)
        delegate = self
        preferredSplitBehavior = .tile
        preferredDisplayMode = .oneBesideSecondary
        displayModeButtonVisibility = .never
        presentsWithGesture = false
        minimumPrimaryColumnWidth = 200
        preferredPrimaryColumnWidth = 224
        maximumPrimaryColumnWidth = 280

        let initialCategory: Category = switch destination {
        case .connectionSettings: .devices
        default: .general
        }
        let categories = SettingsCategoriesController(initial: initialCategory, close: self.close) { [weak self] category in
            self?.showCategory(category)
        }
        setViewController(UINavigationController(rootViewController: categories), for: .primary)
        showCategory(initialCategory, destination: destination)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var ruleEditor: LibraryRuleController? {
        libraryNavigation?.viewControllers.compactMap { $0 as? LibraryRuleController }.last
    }

    private var hasLibraryDrafts: Bool {
        libraryNavigation != nil && (library.hasUnsaved || ruleEditor?.hasUnsavedChanges == true)
    }

    func updateLibraryDismissal() {
        isModalInPresentation = hasLibraryDrafts || ruleEditor?.working == true
    }

    fileprivate func requestClose(then action: @escaping () -> Void = {}) {
        guard ruleEditor?.working != true else { return }
        let complete = { [finish] in
            finish()
            action()
        }
        guard hasLibraryDrafts else { complete(); return }
        let alert = UIAlertController(title: L10n.text("放弃未保存的修改？"),
                                      message: L10n.text("关闭后，资源库中尚未保存的修改将丢失。"), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("放弃修改"), style: .destructive) { _ in complete() })
        present(alert, animated: true)
    }

    private func showCategory(_ category: Category, destination: WorkspaceCommand? = nil) {
        // An assembly rule can be halfway through editing when the user checks another Settings page.
        if category == .library, let libraryNavigation {
            if viewController(for: .secondary) !== libraryNavigation {
                setViewController(libraryNavigation, for: .secondary)
            }
            if isCollapsed { show(.secondary) }
            return
        }
        let pages: [UIViewController]
        switch category {
        case .general:
            let general = GeneralSettingsViewController(windowStore: windowStore, browsers: browsers, close: close)
            if destination == .telemetrySettings {
                pages = [general, general.page(.telemetry)]
            } else if destination == .problems {
                pages = [general, general.page(.problems)]
            } else {
                pages = [general]
            }
        case .conversation:
            let conversation = ConversationPreferencesController()
            conversation.addSettingsDoneButton(close)
            pages = [conversation]
        case .library:
            pages = [LibraryHomeController(library: library, close: close)]
        case .shortcuts:
            pages = [ShortcutHelpViewController(title: category.title, close: close)]
        case .devices:
            let devicePage = DevicesViewController(windowStore: windowStore, close: close, browsers: browsers)
            if destination == .connectionSettings {
                pages = [devicePage, devicePage.connectionPage()]
            } else {
                pages = [devicePage]
            }
        }
        let detail = UINavigationController()
        detail.setViewControllers(pages, animated: false)
        if category == .library { libraryNavigation = detail }
        setViewController(detail, for: .secondary)
        if destination == nil, isCollapsed { show(.secondary) }
    }

    func splitViewController(_ splitViewController: UISplitViewController,
                             topColumnForCollapsingToProposedTopColumn proposed: UISplitViewController.Column) -> UISplitViewController.Column {
        initialDestination == .settings ? .primary : .secondary
    }

    #if DEBUG
    var acceptanceDetail: UIViewController {
        let primary = viewController(for: .primary) as? UINavigationController
        let secondary = viewController(for: .secondary) as? UINavigationController
        let visible = isCollapsed && secondary?.viewIfLoaded?.window == nil ? primary : secondary
        return visible?.topViewController ?? self
    }

    var acceptanceCategories: [[String: Any]] {
        let navigation = viewController(for: .primary) as? UINavigationController
        return (navigation?.viewControllers.first as? SettingsCategoriesController)?.acceptanceRows ?? []
    }
    #endif
}

private final class SettingsCategoriesController: DeviceSettingsListController {
    private let initial: SettingsViewController.Category
    private let open: (SettingsViewController.Category) -> Void
    override var listAppearance: UICollectionLayoutListConfiguration.Appearance { .sidebar }
    override var keepsSelection: Bool { true }

    init(initial: SettingsViewController.Category, close: @escaping () -> Void,
         open: @escaping (SettingsViewController.Category) -> Void) {
        self.initial = initial
        self.open = open
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("设置")
        addSettingsDoneButton(close)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        refreshRows()
        list.selectItem(at: source.indexPath(for: initial.rawValue), animated: false, scrollPosition: [])
    }

    override func viewWillLayoutSubviews() {
        super.viewWillLayoutSubviews()
        // In two columns the detail navigation bar owns Done.
        let hidden = splitViewController?.isCollapsed == false
        if let done = navigationItem.rightBarButtonItem, done.isHidden != hidden { done.isHidden = hidden }
    }

    override func sections() -> [(String, [Row])] {
        [("", SettingsViewController.Category.allCases.map {
            Row(id: $0.rawValue, title: $0.title, symbol: $0.symbol)
        })]
    }

    override func select(_ id: String) {
        guard let category = SettingsViewController.Category(rawValue: id) else { return }
        list.selectItem(at: source.indexPath(for: id), animated: false, scrollPosition: [])
        open(category)
    }
}

private final class GeneralSettingsViewController: DeviceSettingsListController {
    private var toolbarObservation: AnyCancellable?
    enum Destination: String, CaseIterable {
        case telemetry, problems, about

        var title: String {
            switch self {
            case .telemetry: L10n.text("本机遥测")
            case .problems: L10n.text("问题")
            case .about: L10n.text("关于与开源许可")
            }
        }
    }

    private let windowStore: WindowStore
    private let browsers: DeviceLists?
    private let close: () -> Void

    init(windowStore: WindowStore, browsers: DeviceLists?, close: @escaping () -> Void) {
        self.windowStore = windowStore
        self.browsers = browsers
        self.close = close
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("通用")
        addSettingsDoneButton(close)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        refreshRows()
        toolbarObservation = WorkspaceToolbarSettings.shared.$showsSplit.dropFirst()
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.refreshRows() }
    }

    override func sections() -> [(String, [Row])] {
        [("", [Row(id: "language", title: L10n.text("界面语言"), detail: L10n.language.title, menu: true),
               Row(id: "split", title: L10n.text("在工具栏显示“拆分”"), toggle: WorkspaceToolbarSettings.shared.showsSplit)]
            + Destination.allCases.map { Row(id: $0.rawValue, title: $0.title, disclosure: true) })]
    }

    override func toggle(_ id: String, _ on: Bool) {
        if id == "split" { WorkspaceToolbarSettings.shared.showsSplit = on }
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard id == "language" else { return [] }
        return InterfaceLanguage.allCases.map { language in
            UIAction(title: language.title, state: language == L10n.language ? .on : .off) { [weak self] _ in
                guard language != L10n.language else { return }
                (self?.splitViewController as? SettingsViewController)?.requestClose { L10n.select(language) }
            }
        }
    }

    override func select(_ id: String) {
        guard let destination = Destination(rawValue: id) else { return }
        navigationController?.pushViewController(page(destination), animated: true)
    }

    func page(_ destination: Destination) -> UIViewController {
        switch destination {
        case .telemetry:
            let telemetry = DeviceTelemetryViewController(directory: windowStore.directory)
            telemetry.addSettingsDoneButton(close)
            return telemetry
        case .problems:
            let problems = DeviceProblemsViewController(windowStore: windowStore, browsers: browsers)
            problems.addSettingsDoneButton(close)
            problems.openConversation = { [weak self, weak windowStore] target in
                (self?.splitViewController as? SettingsViewController)?.requestClose { [weak windowStore] in
                    windowStore?.open(target)
                }
            }
            problems.openDevice = { [weak problems, weak windowStore, close] peer in
                guard let windowStore else { return }
                problems?.navigationController?.pushViewController(
                    DeviceDetailsController(windowStore: windowStore, peer: peer, live: true, close: close), animated: true)
            }
            return problems
        case .about:
            let about = DeviceLicenseViewController()
            about.addSettingsDoneButton(close)
            return about
        }
    }
}

private final class DeviceLicenseViewController: UIViewController {
    override func loadView() {
        let text = UITextView()
        text.isEditable = false
        text.adjustsFontForContentSizeCategory = true
        text.font = .preferredFont(forTextStyle: .body)
        text.dataDetectorTypes = .link
        text.textContainerInset = UIEdgeInsets(top: 18, left: 20, bottom: 18, right: 20)
        view = text
        title = L10n.text("关于与开源许可")
        Task {
            text.text = await Task.detached {
                let info = Bundle.main.infoDictionary
                let version = info?["VeluneDisplayVersion"] as? String ?? info?["CFBundleShortVersionString"] as? String ?? ""
                var sections = ["Velune \(version)", L10n.text("iPad 与 iPhone 版"), L10n.text("Velune 按 GNU AGPL-3.0-only 发布。"), "https://github.com/xiaoland/velune/releases/download/v\(version)/velune-v\(version)-source.tar.gz"]
                for name in ["project-license", "rust-licenses", "swift-licenses"] {
                    if let url = Bundle.main.url(forResource: name, withExtension: "txt") {
                        do { sections.append(try String(contentsOf: url, encoding: .utf8)) }
                        catch { sections.append(error.localizedDescription) }
                    }
                }
                return sections.joined(separator: "\n\n")
            }.value
        }
    }
}
