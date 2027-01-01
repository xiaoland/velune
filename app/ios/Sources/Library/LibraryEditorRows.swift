import UIKit

struct LibraryEditorRow {
    enum Tint { case normal, secondary, action, destructive }

    enum Content {
        case status(LibraryEditorController.StatusText)
        case field(title: String, path: WritableKeyPath<LibraryDraft, String>, placeholder: String?, monospaced: Bool)
        case text(label: String, path: WritableKeyPath<LibraryDraft, String>, height: CGFloat, monospaced: Bool)
        case segment(title: String, options: [String], selected: Int, change: (Int) -> Void)
        case toggle(title: String, on: Bool, change: (Bool) -> Void)
        case pair(Int)
        case json
        case plain(title: String, detail: String?, symbol: String?, tint: Tint, disclosure: Bool)
        case choice(title: String, current: String, options: [(label: String, value: String)], set: (String) -> Void)
    }

    let content: Content
    var perform: (() -> Void)?
    var remove: (() -> Void)?

    init(_ content: Content, perform: (() -> Void)? = nil, remove: (() -> Void)? = nil) {
        self.content = content
        self.perform = perform
        self.remove = remove
    }

    var isTappable: Bool {
        return perform != nil
    }

    static func plain(_ title: String, detail: String? = nil, symbol: String? = nil, tint: Tint = .normal, disclosure: Bool = false,
                      perform: @escaping () -> Void, remove: (() -> Void)? = nil) -> Self {
        Self(.plain(title: title, detail: detail, symbol: symbol, tint: tint, disclosure: disclosure), perform: perform, remove: remove)
    }
}

extension LibraryEditorController {
    func edit(_ change: @escaping (inout LibraryDraft) -> Void) {
        library.update(key) { change(&$0.draft) }
    }

    func cell(for row: LibraryEditorRow, in table: UITableView, at path: IndexPath) -> UITableViewCell {
        switch row.content {
        case .status(let status):
            let cell = table.dequeueReusableCell(withIdentifier: "library.plain", for: path)
            var content = cell.defaultContentConfiguration()
            content.text = status.text
            content.secondaryText = status.detail
            content.secondaryTextProperties.numberOfLines = 0
            content.textProperties.color = status.isError ? .systemRed : .secondaryLabel
            content.image = UIImage(systemName: status.symbol)
            content.imageProperties.tintColor = status.isError ? .systemRed : .secondaryLabel
            cell.contentConfiguration = content
            cell.selectionStyle = .none
            cell.accessoryView = nil
            cell.accessoryType = .none
            return cell
        case .field(let title, let keyPath, let placeholder, let monospaced):
            let cell = table.dequeueReusableCell(withIdentifier: LibraryFieldCell.reuse, for: path) as! LibraryFieldCell
            cell.configure(title: title, text: session?.draft[keyPath: keyPath] ?? "", placeholder: placeholder, monospaced: monospaced) { [weak self] text in
                self?.edit { $0[keyPath: keyPath] = text }
            }
            return cell
        case .text(let label, let keyPath, let height, let monospaced):
            let cell = table.dequeueReusableCell(withIdentifier: LibraryTextCell.reuse, for: path) as! LibraryTextCell
            let bodyHeight = kind == .instructions ? max(height, view.safeAreaLayoutGuide.layoutFrame.height * 0.65) : height
            cell.configure(label: label, text: session?.draft[keyPath: keyPath] ?? "", height: bodyHeight, monospaced: monospaced) { [weak self] text in
                self?.edit { $0[keyPath: keyPath] = text }
            }
            cell.onGrow = { [weak table] in table?.beginUpdates(); table?.endUpdates() }
            return cell
        case .segment(let title, let options, let selected, let change):
            let cell = table.dequeueReusableCell(withIdentifier: LibrarySegmentCell.reuse, for: path) as! LibrarySegmentCell
            cell.configure(title: title, options: options, selected: selected, onChange: change)
            return cell
        case .toggle(let title, let on, let change):
            let cell = table.dequeueReusableCell(withIdentifier: "library.plain", for: path)
            var content = cell.defaultContentConfiguration()
            content.text = title
            cell.contentConfiguration = content
            let control = UISwitch()
            control.isOn = on
            control.accessibilityLabel = title
            control.addAction(UIAction { [weak control] _ in change(control?.isOn ?? false) }, for: .valueChanged)
            cell.accessoryView = control
            cell.selectionStyle = .none
            return cell
        case .pair(let index):
            let cell = table.dequeueReusableCell(withIdentifier: LibraryPairCell.reuse, for: path) as! LibraryPairCell
            let pair = session?.draft.pairs.indices.contains(index) == true ? session?.draft.pairs[index] : nil
            cell.configure(key: pair?.key ?? "", value: pair?.value ?? "", reveals: revealsSecrets, onKey: { [weak self] text in
                self?.edit { if $0.pairs.indices.contains(index) { $0.pairs[index].key = text } }
            }, onValue: { [weak self] text in
                self?.edit { if $0.pairs.indices.contains(index) { $0.pairs[index].value = text } }
            })
            return cell
        case .json:
            let cell = table.dequeueReusableCell(withIdentifier: LibraryTextCell.reuse, for: path) as! LibraryTextCell
            cell.configure(label: L10n.text("MCP 声明 JSON"), text: jsonText, height: 260, monospaced: true) { [weak self] text in
                self?.jsonEdited(text)
            }
            cell.onGrow = { [weak table] in table?.beginUpdates(); table?.endUpdates() }
            return cell
        case .plain(let title, let detail, let symbol, let tint, let disclosure):
            let cell = table.dequeueReusableCell(withIdentifier: "library.plain", for: path)
            var content = cell.defaultContentConfiguration()
            content.text = title
            content.secondaryText = detail
            content.secondaryTextProperties.numberOfLines = 0
            content.image = symbol.flatMap(UIImage.init(systemName:))
            switch tint {
            case .normal: break
            case .secondary: content.textProperties.color = .secondaryLabel
            case .action: content.textProperties.color = cell.tintColor
            case .destructive: content.textProperties.color = .systemRed
            }
            cell.contentConfiguration = content
            cell.accessoryView = nil
            cell.accessoryType = disclosure ? .disclosureIndicator : .none
            cell.selectionStyle = row.perform == nil ? .none : .default
            return cell
        case .choice(let title, let current, let options, let set):
            let cell = table.dequeueReusableCell(withIdentifier: "library.plain", for: path)
            var content = cell.defaultContentConfiguration()
            content.text = title
            cell.contentConfiguration = content
            var style = UIButton.Configuration.plain()
            style.title = options.first { $0.value == current }?.label ?? current
            style.image = UIImage(systemName: "chevron.up.chevron.down")
            style.imagePlacement = .trailing
            style.imagePadding = 6
            let button = UIButton(configuration: style)
            button.accessibilityLabel = title
            button.accessibilityValue = style.title
            button.showsMenuAsPrimaryAction = true
            button.menu = UIMenu(children: options.map { option in
                UIAction(title: option.label, state: option.value == current ? .on : .off) { _ in set(option.value) }
            })
            button.sizeToFit()
            cell.accessoryType = .none
            cell.accessoryView = button
            cell.selectionStyle = .none
            return cell
        }
    }

    struct StatusText: Equatable {
        let text: String
        let detail: String?
        let symbol: String
        let isError: Bool
    }

    var statusText: StatusText? {
        if let loadFailure, session == nil { return StatusText(text: L10n.text("无法读取资源"), detail: loadFailure, symbol: "exclamationmark.triangle", isError: true) }
        guard let session else { return StatusText(text: L10n.text("正在读取资源…"), detail: nil, symbol: "ellipsis.circle", isError: false) }
        if let message { return StatusText(text: message, detail: nil, symbol: "exclamationmark.triangle", isError: true) }
        if let reason = session.invalidJSON {
            return StatusText(text: L10n.text("请修正 JSON 后再保存。"), detail: reason, symbol: "exclamationmark.triangle", isError: true)
        }
        if !connected {
            return StatusText(text: L10n.text("设备离线，连接后可保存"), detail: nil, symbol: "wifi.slash", isError: false)
        }
        if let jsonNote { return StatusText(text: jsonNote, detail: nil, symbol: "info.circle", isError: false) }
        return nil
    }
}
