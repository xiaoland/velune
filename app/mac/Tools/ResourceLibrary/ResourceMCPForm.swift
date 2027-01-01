import AppKit

@MainActor final class ResourceMCPForm: NSViewController, NSTextFieldDelegate {
    private var draft: TemplateDraft
    private let editable: Bool
    private let changed: (TemplateDraft) -> Void
    private let jsonChanged: (String?) -> Void
    private var json: String?
    private var showsJSON: Bool
    private var reveals = false
    private var optionsExpanded = false
    private let pane = NSView()
    private let message = ToolUI.label(secondary: true, lines: 0)
    private var secureIDs: [ObjectIdentifier: UUID] = [:]

    init(draft: TemplateDraft, editable: Bool, invalidJSON: String?, jsonChanged: @escaping (String?) -> Void,
         changed: @escaping (TemplateDraft) -> Void) {
        self.draft = draft
        self.editable = editable
        self.changed = changed
        self.jsonChanged = jsonChanged
        json = invalidJSON
        showsJSON = invalidJSON != nil
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        var rows: [NSView] = []
        if editable {
            let mode = ToolPicker([L10n.text("表单"), "JSON"], selected: showsJSON ? 1 : 0) { [weak self] index in
                guard let self else { return }
                showsJSON = index == 1
                render()
            }
            rows.append(ToolUI.form([(L10n.text("编辑方式"), mode)]))
        }
        rows.append(pane)
        let stack = ToolUI.column(rows)
        view = stack
        for row in rows { ToolUI.width(row, in: stack) }
        render()
    }

    private func render() {
        secureIDs.removeAll()
        message.removeFromSuperview()
        pane.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(showsJSON ? jsonForm() : structuredForm(), in: pane)
    }

    private func jsonForm() -> NSView {
        let editor = ResourceTextEditor(json ?? draft.mcpJSON, editable: true) { [weak self] text in
            guard let self else { return }
            json = text
            var value = draft
            do {
                let ignored = try value.applyMCPJSON(text)
                draft = value
                changed(value)
                jsonChanged(nil)
                message.stringValue = ignored.isEmpty ? "" : L10n.text("已忽略不支持的字段：{value}", ignored.joined(separator: L10n.text("、")))
            } catch {
                jsonChanged(text)
                message.stringValue = error.localizedDescription
            }
        }
        editor.heightAnchor.constraint(greaterThanOrEqualToConstant: 230).isActive = true
        editor.text.setAccessibilityLabel(L10n.text("MCP 声明 JSON"))
        if let json {
            var value = draft
            do { _ = try value.applyMCPJSON(json); message.stringValue = "" }
            catch { message.stringValue = error.localizedDescription }
        }
        let help = ToolUI.label(L10n.text("可粘贴单个服务器声明。JSON 中的环境变量和请求头可能包含密钥。"), secondary: true, lines: 2)
        let stack = ToolUI.column([help, editor, message])
        for row in [help, editor, message] { ToolUI.width(row, in: stack) }
        return stack
    }

    private func structuredForm() -> NSView {
        let mode = ToolPicker([L10n.text("本地进程（stdio）"), "HTTP"], selected: draft.isHTTP ? 1 : 0) { [weak self] index in
            guard let self else { return }
            draft.isHTTP = index == 1
            publish()
            render()
        }
        mode.isEnabled = editable
        var entries: [(String, NSView)] = [(L10n.text("传输"), mode)]
        var options: [(String, NSView)] = []
        if draft.isHTTP {
            entries.append((L10n.text("地址"), field(\.url, placeholder: "https://")))
        } else {
            let args = ResourceTextEditor(draft.arguments, editable: editable) { [weak self] value in
                self?.draft.arguments = value
                self?.publish()
            }
            args.heightAnchor.constraint(equalToConstant: 70).isActive = true
            args.text.setAccessibilityLabel(L10n.text("参数（每行一个）"))
            entries += [(L10n.text("命令"), field(\.command)), (L10n.text("参数（每行一个）"), args)]
            options.append((L10n.text("工作目录"), field(\.cwd, placeholder: L10n.text("可选，绝对路径"))))
        }
        options.append((L10n.text("超时（秒）"), field(\.timeout, placeholder: L10n.text("可选"))))
        let show = ToolToggle(L10n.text("显示值"), checked: reveals) { [weak self] value in self?.reveals = value; self?.render() }
        let add = ToolButton(L10n.text("添加")) { [weak self] in
            guard let self else { return }
            draft.pairs.append(.init(key: "", value: ""))
            publish()
            render()
        }
        add.isHidden = !editable
        let header = ToolUI.row(ToolUI.heading(draft.isHTTP ? L10n.text("请求头") : L10n.text("环境变量")), NSView(), show, add)
        show.isHidden = draft.pairs.isEmpty
        header.isHidden = !editable && draft.pairs.isEmpty
        let rows: [NSView] = [ToolUI.form(options), header] + draft.pairs.map(pairRow)
        let content = ToolUI.column(rows)
        for row in rows { ToolUI.width(row, in: content) }
        let title = draft.isHTTP ? L10n.text("超时与请求头") : L10n.text("目录、超时与环境变量")
        let section = DisclosureSectionView(title: title, content: content, expanded: optionsExpanded, summary: optionsSummary)
        section.identify("resource-mcp-options")
        section.onChange = { [weak self, weak section] expanded in
            self?.optionsExpanded = expanded
            if !expanded { section?.summary = self?.optionsSummary }
        }
        let fields = ToolUI.form(entries)
        let stack = ToolUI.column([fields, section])
        ToolUI.width(fields, in: stack)
        ToolUI.width(section, in: stack)
        return stack
    }

    private var optionsSummary: String? {
        var values: [String] = []
        if !draft.isHTTP, !draft.cwd.isEmpty { values.append(TargetPathDisplay.path(draft.cwd, keeping: 1)) }
        if !draft.timeout.isEmpty { values.append(L10n.text("{value} 秒", draft.timeout)) }
        if !draft.pairs.isEmpty { values.append(DisclosureSectionView.itemCount(draft.pairs.count)) }
        return values.isEmpty ? nil : values.joined(separator: L10n.text("，"))
    }

    private func field(_ path: WritableKeyPath<TemplateDraft, String>, placeholder: String = "") -> ToolField {
        let field = ToolField.resource(draft[keyPath: path], placeholder: placeholder) { [weak self] value in
            self?.draft[keyPath: path] = value
            self?.publish()
        }
        field.isEditable = editable
        return field
    }

    private func pairRow(_ pair: DraftKeyValue) -> NSView {
        let key = ToolField.resource(pair.key, placeholder: L10n.text("名称")) { [weak self] key in
            guard let self, let index = draft.pairs.firstIndex(where: { $0.id == pair.id }) else { return }
            draft.pairs[index].key = key
            publish()
        }
        key.isEditable = editable
        key.widthAnchor.constraint(lessThanOrEqualToConstant: 160).isActive = true
        let value: NSTextField
        if reveals {
            value = ToolField.resource(pair.value, placeholder: L10n.text("值")) { [weak self] in self?.setValue($0, id: pair.id) }
        } else {
            let secure = NSSecureTextField(frame: .zero)
            secure.bezelStyle = .roundedBezel
            secure.stringValue = pair.value
            secure.placeholderString = L10n.text("值")
            secure.delegate = self
            secureIDs[ObjectIdentifier(secure)] = pair.id
            value = secure
        }
        value.isEditable = editable
        let remove = WorkspaceActionButton(symbol: "minus.circle", label: L10n.text("移除"))
        remove.isHidden = !editable
        remove.perform = { [weak self] in
            guard let self else { return }
            draft.pairs.removeAll { $0.id == pair.id }
            publish()
            render()
        }
        return ToolUI.row(key, value, remove)
    }

    func controlTextDidChange(_ notification: Notification) {
        guard let field = notification.object as? NSSecureTextField, let id = secureIDs[ObjectIdentifier(field)] else { return }
        setValue(field.stringValue, id: id)
    }

    private func setValue(_ value: String, id: UUID) {
        guard let index = draft.pairs.firstIndex(where: { $0.id == id }) else { return }
        draft.pairs[index].value = value
        publish()
    }

    private func publish() {
        if json != nil { json = nil; jsonChanged(nil) }
        changed(draft)
    }
}
