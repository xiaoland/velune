import AppKit

@MainActor final class ProjectFolderBrowser: NSStackView {
    private let environment: ProjectEnvironment
    private let selected: (String) -> Void
    private var folders: ProjectFolders?
    private let location = ToolUI.label(secondary: true, lines: 2)
    private let children = NSPopUpButton()
    private let up = NSButton()
    private let descend = NSButton()
    private let choose = NSButton()

    init(environment: ProjectEnvironment, selected: @escaping (String) -> Void) {
        self.environment = environment
        self.selected = selected
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .width
        spacing = 7
        children.setAccessibilityLabel(L10n.text("子文件夹"))
        children.setAccessibilityIdentifier("project-folder-children")
        for (button, title, action) in [
            (up, L10n.text("上一级"), #selector(openParent)),
            (descend, L10n.text("打开文件夹"), #selector(openChild)),
            (choose, L10n.text("选择当前文件夹"), #selector(selectFolder)),
        ] {
            button.title = title
            button.target = self
            button.action = action
        }
        addArrangedSubview(location)
        addArrangedSubview(children)
        addArrangedSubview(ToolUI.row(up, descend, NSView(), choose))
        setButtons(loading: true)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func open(_ path: String?) {
        setButtons(loading: true)
        location.stringValue = path ?? L10n.text("正在读取文件夹…")
        let environment = self.environment
        Task { [weak self] in
            do {
                let folders = try await environment.host.store.browseProjectFolders(environmentID: environment.id, path: path)
                guard let self else { return }
                self.folders = folders
                location.stringValue = folders.path
                children.removeAllItems()
                children.addItems(withTitles: folders.children.map { ($0 as NSString).lastPathComponent })
                setButtons(loading: false)
            } catch {
                guard let self else { return }
                location.stringValue = L10n.diagnostic(error.localizedDescription)
                setButtons(loading: false)
            }
        }
    }

    private func setButtons(loading: Bool) {
        let available = !loading && environment.host.available
        up.isEnabled = available && folders?.parent != nil
        children.isEnabled = available && !((folders?.children ?? []).isEmpty)
        descend.isEnabled = children.isEnabled
        choose.isEnabled = available && folders != nil
    }

    @objc private func openParent() { if let path = folders?.parent { open(path) } }

    @objc private func openChild() {
        guard let folders, folders.children.indices.contains(children.indexOfSelectedItem) else { return }
        open(folders.children[children.indexOfSelectedItem])
    }

    @objc private func selectFolder() { if let folders { selected(folders.path) } }
}
