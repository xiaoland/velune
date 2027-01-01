import UIKit

extension WorkspaceController {
    func namedWindowActions() -> [UIMenuElement] {
        let entry = windowStore.namedWindow
        var items: [UIMenuElement] = [
            UIAction(title: L10n.text("保存窗口")) { [weak self] _ in
                if entry == nil { self?.editWindowName(asCopy: false) }
                else { self?.windowStore.persist() }
            },
            UIAction(title: L10n.text("窗口另存为…")) { [weak self] _ in self?.editWindowName(asCopy: true) },
        ]
        if entry != nil {
            items.append(UIAction(title: L10n.text("重命名窗口")) { [weak self] _ in self?.editWindowName(asCopy: false) })
        }
        let saved = windowStore.namedWindows.map { item in
            UIMenu(title: item.name, children: [
                UIAction(title: L10n.text("打开窗口"), attributes: supportsMultipleWindows ? [] : .disabled) { [weak self] _ in
                    guard let self, let openWindow else { return }
                    windowStore.openNamed(item.id, open: openWindow)
                },
                UIAction(title: L10n.text("删除"), attributes: .destructive) { [weak self] _ in self?.confirmDeleteWindow(item) },
            ])
        }
        if !saved.isEmpty { items.append(UIMenu(title: L10n.text("已保存的窗口"), children: saved)) }
        return items
    }

    private func editWindowName(asCopy: Bool) {
        let entry = windowStore.namedWindow
        let title = entry != nil && !asCopy ? L10n.text("重命名窗口") : L10n.text("保存窗口")
        let dialog = UIAlertController(title: title, message: nil, preferredStyle: .alert)
        dialog.addTextField {
            $0.placeholder = L10n.text("窗口名称")
            $0.text = entry?.name
        }
        dialog.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        dialog.addAction(UIAlertAction(title: L10n.text("保存"), style: .default) { [weak self, weak dialog] _ in
            guard let name = dialog?.textFields?.first?.text else { return }
            self?.windowStore.saveWindow(named: name, asCopy: asCopy)
        })
        presenter?.present(dialog, animated: true)
    }

    private func confirmDeleteWindow(_ item: NamedWorkspaceWindow) {
        let dialog = UIAlertController(title: L10n.text("删除已保存窗口？"), message: item.name, preferredStyle: .alert)
        dialog.addAction(UIAlertAction(title: L10n.text("取消"), style: .cancel))
        dialog.addAction(UIAlertAction(title: L10n.text("删除"), style: .destructive) { [weak self] _ in
            self?.windowStore.deleteNamed(item.id)
        })
        presenter?.present(dialog, animated: true)
    }
}
