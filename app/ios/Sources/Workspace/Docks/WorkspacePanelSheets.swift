import Combine
import UIKit

@MainActor
final class WorkspacePanelNavigation: UINavigationController, UIAdaptivePresentationControllerDelegate {
    var onDismiss: (() -> Void)?

    convenience init(root: UIViewController) {
        self.init(root: root, detents: [.medium(), .large()])
    }

    init(root: UIViewController, detents: [UISheetPresentationController.Detent]) {
        super.init(rootViewController: root)
        modalPresentationStyle = .pageSheet
        sheetPresentationController?.detents = detents
        sheetPresentationController?.prefersGrabberVisible = true
        presentationController?.delegate = self
    }

    required init?(coder: NSCoder) { fatalError() }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) { onDismiss?() }
}

@MainActor
final class WorkspacePanelSheets {
    private weak var host: WorkspaceViewController?
    private let controller: WorkspaceController
    private var observation: AnyCancellable?
    private var sheet: WorkspacePanelNavigation?
    private enum Kind { case problems, links }
    private var kind: Kind?
    private var dismissing = false

    init(host: WorkspaceViewController) {
        self.host = host
        controller = host.controller
        observation = controller.$problems.combineLatest(controller.$linkMatches)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _, _ in self?.refresh() }
    }

    func refresh() {
        guard let host, host.viewIfLoaded?.window != nil, !dismissing else { return }
        if let sheet {
            let needed = kind == .problems ? controller.problems : controller.linkMatches != nil
            if !needed {
                dismissing = true
                sheet.dismiss(animated: true) { [weak self] in
                    self?.sheet = nil
                    self?.kind = nil
                    self?.dismissing = false
                    self?.refresh()
                }
            }
            return
        }
        let next: Kind
        let content: UIViewController
        if controller.problems {
            next = .problems
            let problems = DeviceProblemsViewController(windowStore: controller.windowStore, browsers: controller.lists)
            problems.openConversation = { [weak controller] target in
                controller?.windowStore.open(target)
                controller?.problems = false
            }
            problems.openDevice = { [weak problems, weak controller] peer in
                guard let controller else { return }
                problems?.navigationController?.pushViewController(
                    DeviceDetailsController(windowStore: controller.windowStore, peer: peer, live: true, close: { [weak controller] in
                        controller?.problems = false
                    }), animated: true)
            }
            problems.navigationItem.leftBarButtonItem = UIBarButtonItem.done(UIAction { [weak controller] _ in
                controller?.problems = false
            })
            content = problems
        } else if controller.linkMatches != nil {
            next = .links
            content = LinkMatchesViewController(controller: controller)
        } else { return }

        let sheet = WorkspacePanelNavigation(root: content)
        sheet.onDismiss = { [weak self] in
            guard let self else { return }
            self.sheet = nil
            self.kind = nil
            if next == .problems { controller.problems = false }
            else { controller.linkMatches = nil }
        }
        self.sheet = sheet
        self.kind = next
        var presenter: UIViewController = host
        while let presented = presenter.presentedViewController { presenter = presented }
        presenter.present(sheet, animated: true)
    }
}

@MainActor
private final class LinkMatchesViewController: UIViewController, UICollectionViewDelegate {
    private let list = WorkspacePanelList()
    private let empty = UILabel()
    private let controller: WorkspaceController
    private var rows: [String: DeviceRow] = [:]
    private var observation: AnyCancellable?

    init(controller: WorkspaceController) {
        self.controller = controller
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        navigationItem.largeTitleDisplayMode = .never
        list.delegate = self
        empty.textAlignment = .center
        empty.textColor = .secondaryLabel
        empty.font = .preferredFont(forTextStyle: .body)
        list.backgroundView = empty
        list.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(list)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            list.leadingAnchor.constraint(equalTo: area.leadingAnchor),
            list.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            list.topAnchor.constraint(equalTo: area.topAnchor),
            list.bottomAnchor.constraint(equalTo: area.bottomAnchor),
        ])
        navigationItem.title = L10n.text("链接中的会话")
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak controller] _ in controller?.linkMatches = nil })
        observation = controller.$linkMatches.receive(on: DispatchQueue.main).sink { [weak self] matches in
            self?.refresh(matches ?? [])
        }
    }

    private func refresh(_ matches: [DeviceRow]) {
        rows.removeAll(keepingCapacity: true)
        let display = matches.compactMap { row -> WorkspacePanelList.Row? in
            let conversation = row.listed.conversation
            let id = "\(row.peer)|\(conversation.runtimeId)|\(conversation.id)"
            guard rows.updateValue(row, forKey: id) == nil else { return nil }
            return .init(id: id, title: conversation.title.localizedText,
                         detail: controller.lists.browsers.count > 1 ? controller.lists.deviceName(row.peer) : nil,
                         disclosure: true)
        }
        empty.text = display.isEmpty ? L10n.text("没有找到匹配会话") : nil
        list.apply([.init(id: "matches", rows: display)])
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        guard let id = list.item(at: indexPath), let row = rows[id] else { return }
        controller.open(row)
        controller.linkMatches = nil
    }
}
