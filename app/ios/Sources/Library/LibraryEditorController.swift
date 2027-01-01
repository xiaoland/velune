import UIKit
import Combine

/// The form owns the draft. Agent assignments and sync issues are managed on the scope page.
final class LibraryEditorController: UIViewController, UITableViewDataSource, UITableViewDelegate {
    enum SectionID { case status, name, content, extra, actions }

    struct Section {
        let id: SectionID
        var title: String?
        var footer: String?
        var rows: [LibraryEditorRow]
    }

    let library: LibraryService
    var key: LibraryEditKey
    let kind: LibraryKind
    let close: () -> Void
    let table = UITableView(frame: .zero, style: .insetGrouped)
    var sections: [Section] = []
    var message: String?
    var loadFailure: String?
    var saving = false
    var revealsSecrets = false
    var showsJSON = false
    var jsonText = ""
    var jsonNote: String?
    var subscriptions = Set<AnyCancellable>()
    private var lastStatus: StatusText?
    private var lastChrome: Chrome?
    private lazy var scopeButton = UIBarButtonItem(title: L10n.text("启用范围"), primaryAction: UIAction { [weak self] _ in
        guard let self, let saved = self.session?.saved, !saved.isNew, !self.busy else { return }
        self.view.endEditing(true)
        let scope = LibraryScopeController(library: self.library, key: self.key, saved: saved, close: self.close) { [weak self] in
            self?.reloadFromHost()
        }
        self.navigationController?.pushViewController(scope, animated: true)
    })
    private lazy var saveButton = UIBarButtonItem(title: L10n.text("保存"), primaryAction: UIAction { [weak self] _ in self?.save() })
    private var scheduled = false
    private(set) var loaded = false

    var peer: String { key.peer }
    var session: LibrarySession? { library.session(key) }
    var catalog: LibraryCatalog? { library.catalog(peer) }
    var busy: Bool { saving || library.isWorking(peer) }
    var connected: Bool { library.directory.isConnected(peer) }

    init(library: LibraryService, key: LibraryEditKey, kind: LibraryKind, close: @escaping () -> Void) {
        self.library = library
        self.key = key
        self.kind = kind
        self.close = close
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        table.dataSource = self
        table.delegate = self
        table.keyboardDismissMode = .interactive
        table.estimatedRowHeight = 52
        table.rowHeight = UITableView.automaticDimension
        table.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(table)
        let safe = view.safeAreaLayoutGuide
        let width = table.widthAnchor.constraint(equalTo: safe.widthAnchor)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            width, table.widthAnchor.constraint(lessThanOrEqualToConstant: 780), table.centerXAnchor.constraint(equalTo: safe.centerXAnchor),
            table.topAnchor.constraint(equalTo: safe.topAnchor), table.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor)
        ])
        table.register(LibraryFieldCell.self, forCellReuseIdentifier: LibraryFieldCell.reuse)
        table.register(LibraryTextCell.self, forCellReuseIdentifier: LibraryTextCell.reuse)
        table.register(LibrarySegmentCell.self, forCellReuseIdentifier: LibrarySegmentCell.reuse)
        table.register(LibraryPairCell.self, forCellReuseIdentifier: LibraryPairCell.reuse)
        table.register(UITableViewCell.self, forCellReuseIdentifier: "library.plain")
        navigationItem.hidesBackButton = true
        navigationItem.leftBarButtonItem = UIBarButtonItem(title: L10n.text("返回"), image: UIImage(systemName: "chevron.backward"),
                                                           primaryAction: UIAction { [weak self] _ in self?.leave() })
        library.objectWillChange.sink { [weak self] in self?.scheduleUpdate() }.store(in: &subscriptions)
        library.directory.objectWillChange.sink { [weak self] in self?.scheduleUpdate() }.store(in: &subscriptions)
        loadSession()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        navigationController?.setToolbarHidden(toolbarItems == nil, animated: animated)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        navigationController?.setToolbarHidden(true, animated: animated)
    }

    // MARK: Loading

    private func loadSession() {
        if session != nil || key.id.hasPrefix("new:") { loaded = true; rebuild(); return }
        let peer = key.peer, id = key.id
        rebuild()
        Task { [weak self] in
            guard let self else { return }
            do { _ = try await self.library.openTemplate(peer, id); self.loadFailure = nil; self.loaded = true }
            catch is CancellationError { return }
            catch { self.loadFailure = mobileError(error) }
            self.rebuild()
        }
    }

    func reloadFromHost() {
        library.discard(key)
        loaded = false
        showsJSON = false
        loadSession()
    }

    // MARK: Updates

    private func scheduleUpdate() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.update()
        }
    }

    /// Keep the input views and selection intact across edits and catalog notifications.
    private func update() {
        guard isViewLoaded else { return }
        updateChrome()
        let status = statusText
        guard status != lastStatus else { return }
        let hasSection = lastStatus != nil
        lastStatus = status
        if let status {
            let section = Section(id: .status, rows: [LibraryEditorRow(.status(status))])
            if hasSection {
                sections[0] = section
                table.reloadSections([0], with: .none)
            } else {
                sections.insert(section, at: 0)
                table.insertSections([0], with: .none)
            }
        } else if hasSection {
            sections.removeFirst()
            table.deleteSections([0], with: .none)
        }
    }

    func rebuild() {
        lastStatus = statusText
        sections = layout()
        table.reloadData()
        updateChrome()
    }

    private struct Chrome: Equatable {
        let isNew: Bool
        let hasDraft: Bool
        let dirty: Bool
        let busy: Bool
        let saving: Bool
        let connected: Bool
    }

    private func updateChrome() {
        let dirty = session?.isDirty == true
        let isNew = session?.draft.isNew ?? key.id.hasPrefix("new:")
        saveButton.isEnabled = dirty && session?.canSave == true && !busy && connected
        navigationItem.leftBarButtonItem?.isEnabled = !saving
        scopeButton.isEnabled = !busy
        (splitViewController as? SettingsViewController)?.updateLibraryDismissal()
        let current = Chrome(isNew: isNew, hasDraft: session != nil, dirty: dirty, busy: busy, saving: saving, connected: connected)
        guard lastChrome != current else { return }
        lastChrome = current
        title = kind.editorTitle(creating: isNew)
        saveButton.title = isNew ? L10n.text("创建") : L10n.text("保存")
        saveButton.style = .done
        var items: [UIBarButtonItem] = []
        if saving {
            let spinner = UIActivityIndicatorView(style: .medium)
            spinner.startAnimating()
            items.append(UIBarButtonItem(customView: spinner))
        } else if session != nil {
            items.append(saveButton)
        }
        var children: [UIMenuElement] = []
        if dirty {
            children.append(UIAction(title: L10n.text("还原"), image: UIImage(systemName: "arrow.uturn.backward"),
                                     attributes: busy ? .disabled : []) { [weak self] _ in self?.revert() })
        }
        children.append(UIAction(title: L10n.text("关闭设置"), image: UIImage(systemName: "xmark"), attributes: busy ? .disabled : []) { [weak self] _ in
            guard let self else { return }
            self.close()
        })
        let canManage = session != nil && !isNew
        if canManage {
            children.append(UIAction(title: L10n.text("删除…"), image: UIImage(systemName: "trash"),
                                     attributes: [.destructive, busy || !connected ? .disabled : []]) { [weak self] _ in self?.confirmDelete() })
        }
        let more = UIBarButtonItem(title: L10n.text("更多操作"), image: UIImage(systemName: "ellipsis.circle"),
                                   primaryAction: nil, menu: UIMenu(children: children))
        if canManage {
            toolbarItems = [scopeButton, .flexibleSpace(), more]
        } else {
            toolbarItems = nil
            items.append(more)
        }
        navigationItem.rightBarButtonItems = items
        if navigationController?.topViewController === self {
            navigationController?.setToolbarHidden(!canManage, animated: false)
        }
    }

    // MARK: Actions

    func save(then done: (() -> Void)? = nil) {
        guard connected, !busy, session?.canSave == true else { return }
        saving = true
        message = nil
        update()
        Task { [weak self] in
            guard let self else { return }
            defer { self.saving = false; self.update() }
            do {
                guard let outcome = try await self.library.save(self.key) else { return }
                let wasNew = self.key.id.hasPrefix("new:")
                self.key = .template(self.peer, outcome.id)
                let catalog = self.catalog
                if let failures = outcome.reports.issues.message(runtimeName: { catalog?.runtimeName($0) ?? $0 }) {
                    self.message = L10n.text("已保存，但以下代理未能同步：{value}", failures)
                } else { self.message = nil }
                if wasNew || done == nil { self.rebuild() } else { self.update() }
                if self.message == nil { done?() }
            } catch {
                self.message = mobileError(error)
                self.update()
            }
        }
    }

    func revert() {
        library.revert(key)
        message = nil
        showsJSON = false
        rebuild()
    }

    private func confirmDelete() {
        guard let name = session?.saved.name else { return }
        let alert = UIAlertController(title: L10n.text("删除“{value}”？", name), message: L10n.text("各代理会保留已有原生内容，并停止从资源库同步。"), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        alert.addAction(UIAlertAction(title: L10n.text("删除"), style: .destructive) { [weak self] _ in
            guard let self, connected, !saving else { return }
            saving = true
            message = nil
            update()
            Task {
                defer { self.saving = false; self.update() }
                do { try await self.library.delete(self.peer, id: self.key.id); self.navigationController?.popViewController(animated: true) }
                catch { self.message = mobileError(error) }
            }
        })
        present(alert, animated: true)
    }

    /// Leaving with unsaved edits asks; a clean editor simply lets go so the next open reads the host again.
    private func leave() {
        guard session?.isDirty == true else {
            library.discard(key)
            navigationController?.popViewController(animated: true)
            return
        }
        let alert = UIAlertController(title: L10n.text("放弃未保存的修改？"), message: L10n.text("这些修改还没有保存到资源库。"), preferredStyle: .alert)
        if saveButton.isEnabled {
            alert.addAction(UIAlertAction(title: L10n.text("保存"), style: .default) { [weak self] _ in
                self?.save { self?.navigationController?.popViewController(animated: true) }
            })
        }
        alert.addAction(UIAlertAction(title: L10n.text("放弃修改"), style: .destructive) { [weak self] _ in
            guard let self else { return }
            self.library.discard(self.key)
            self.navigationController?.popViewController(animated: true)
        })
        alert.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        present(alert, animated: true)
    }

    func showAlert(_ title: String, _ detail: String? = nil) {
        let alert = UIAlertController(title: title, message: detail, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: L10n.text("好"), style: .default))
        present(alert, animated: true)
    }

    // MARK: Table

    func numberOfSections(in tableView: UITableView) -> Int { sections.count }
    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { sections[section].rows.count }
    func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? { sections[section].title }
    func tableView(_ tableView: UITableView, titleForFooterInSection section: Int) -> String? { sections[section].footer }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        cell(for: sections[indexPath.section].rows[indexPath.row], in: tableView, at: indexPath)
    }

    func tableView(_ tableView: UITableView, shouldHighlightRowAt indexPath: IndexPath) -> Bool {
        sections[indexPath.section].rows[indexPath.row].isTappable
    }

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        let row = sections[indexPath.section].rows[indexPath.row]
        row.perform?()
    }

    func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard let remove = sections[indexPath.section].rows[indexPath.row].remove else { return nil }
        let action = UIContextualAction(style: .destructive, title: L10n.text("移除")) { _, _, done in remove(); done(true) }
        return UISwipeActionsConfiguration(actions: [action])
    }
}
