import UIKit

/// The fields of each kind. Structural changes (kind options, rows added or removed) rebuild the form; typing never does.
extension LibraryEditorController {
    func layout() -> [Section] {
        var result: [Section] = []
        if let statusText { result.append(Section(id: .status, rows: [LibraryEditorRow(.status(statusText))])) }
        guard let draft = session?.draft else {
            if loadFailure != nil {
                result.append(Section(id: .actions, rows: [.plain(L10n.text("重试"), tint: .action, perform: { [weak self] in
                    self?.loadFailure = nil
                    self?.reloadFromHost()
                })]))
            }
            return result
        }
        let nameTitle = draft.kind == .instructions ? L10n.text("标题") : L10n.text("名称")
        result.append(Section(id: .name, rows: [LibraryEditorRow(.field(title: nameTitle, path: \.name, placeholder: nil, monospaced: false))]))
        switch draft.kind {
        case .instructions:
            result.append(Section(id: .content, title: L10n.text("正文"),
                                  rows: [LibraryEditorRow(.text(label: L10n.text("用户指令"), path: \.body, height: 260, monospaced: false))]))
        case .pathRules:
            result.append(Section(id: .content, rows: [
                LibraryEditorRow(.field(title: L10n.text("文件匹配模式"), path: \.pattern, placeholder: "src/**/*.ts", monospaced: true))]))
            result.append(Section(id: .extra, title: L10n.text("指令"), rows: [
                LibraryEditorRow(.text(label: L10n.text("指令"), path: \.body, height: 260, monospaced: false))]))
        case .outputStyles:
            result.append(Section(id: .content, title: L10n.text("输出风格"), rows: [
                LibraryEditorRow(.text(label: L10n.text("输出风格"), path: \.body, height: 260, monospaced: false))]))
        case .commandPolicies:
            result.append(Section(id: .content, title: "Codex .rules", footer: L10n.text("规则可以允许命令免审批执行，请先审阅。"),
                                  rows: [LibraryEditorRow(.text(label: "Codex .rules", path: \.body, height: 260, monospaced: true))]))
        case .hooks:
            var rows = [LibraryEditorRow(.choice(title: L10n.text("触发事件"), current: draft.hookEvent,
                                                  options: draft.hookEvents.map { ($0, $0) }) { [weak self] value in
                self?.edit { $0.hookEvent = value }
                self?.rebuild()
            })]
            if draft.matchesTools {
                rows.append(LibraryEditorRow(.field(title: L10n.text("匹配工具名"), path: \.hookMatcher,
                                                    placeholder: L10n.text("可选，正则表达式"), monospaced: true)))
            }
            rows.append(LibraryEditorRow(.field(title: L10n.text("超时（秒）"), path: \.timeout, placeholder: L10n.text("可选"), monospaced: false)))
            result.append(Section(id: .content, rows: rows))
            result.append(Section(id: .extra, title: L10n.text("自动执行的命令"),
                                  footer: L10n.text("启用后，代理可自动执行命令。Codex 需要先在 /hooks 中确认信任。"),
                                  rows: [LibraryEditorRow(.text(label: L10n.text("自动执行的命令"), path: \.body, height: 220, monospaced: true))]))
        case .commands:
            result.append(Section(id: .content, rows: [
                LibraryEditorRow(.field(title: L10n.text("描述"), path: \.description, placeholder: nil, monospaced: false)),
                LibraryEditorRow(.field(title: L10n.text("参数提示"), path: \.argumentHint, placeholder: L10n.text("例如 [文件]，可选"), monospaced: false))]))
            result.append(Section(id: .extra, title: L10n.text("命令内容"), rows: [LibraryEditorRow(.text(label: L10n.text("命令内容"), path: \.body, height: 220, monospaced: false))]))
        case .subagents: result += subagentSections(draft)
        case .mcp: result += mcpSections(draft)
        case .skills: result += skillSections(draft)
        }
        return result
    }

    // MARK: Subagents

    private func subagentSections(_ draft: LibraryDraft) -> [Section] {
        var model: [LibraryEditorRow] = [LibraryEditorRow(.segment(title: L10n.text("模型"), options: modelOptions(draft), selected: modelIndex(draft)) { [weak self] index in
            guard let self else { return }
            let sources = self.modelSources(draft)
            self.edit { $0.modelSource = sources[min(index, sources.count - 1)] }
            self.rebuild()
        })]
        if draft.modelSource == .native {
            model.append(LibraryEditorRow(.field(title: L10n.text("模型 ID"), path: \.model, placeholder: nil, monospaced: true)))
        }
        let efforts = ["", "none", "minimal", "low", "medium", "high", "xhigh", "max"]
        let values = efforts.contains(draft.effort) ? efforts : efforts + [draft.effort]
        model.append(LibraryEditorRow(.choice(title: L10n.text("推理强度"), current: draft.effort,
                                              options: values.map { ($0.isEmpty ? L10n.text("不指定") : $0, $0) }) { [weak self] value in
            self?.edit { $0.effort = value }
            self?.rebuild()
        }))
        let skillNames = (catalog?.items(of: .skills).map(\.name) ?? [])
        let skillItems = skillNames + draft.skills.filter { !skillNames.contains($0) }.sorted()
        let skills = skillItems.map { name in
            LibraryEditorRow(.toggle(title: skillNames.contains(name) ? name : L10n.text("{value}（不在资源库中）", name), on: draft.skills.contains(name)) { [weak self] on in
                self?.edit { if on { if !$0.skills.contains(name) { $0.skills.append(name) } } else { $0.skills.removeAll { $0 == name } } }
            })
        }
        return [
            Section(id: .content, title: L10n.text("描述"), rows: [LibraryEditorRow(.text(label: L10n.text("描述"), path: \.description, height: 70, monospaced: false))]),
            Section(id: .extra, footer: draft.modelSource == .velune ? L10n.text("此模型用于经 Velune 网关执行的轮次。") : nil, rows: model + [
                LibraryEditorRow(.field(title: L10n.text("工具"), path: \.tools, placeholder: L10n.text("以逗号分隔，可选"), monospaced: false))]),
            Section(id: .extra, title: L10n.text("技能"), footer: skills.isEmpty ? L10n.text("资源库中还没有技能") : nil, rows: skills),
            Section(id: .extra, title: L10n.text("指令"), rows: [LibraryEditorRow(.text(label: L10n.text("指令"), path: \.body, height: 200, monospaced: false))]),
        ]
    }

    private func modelSources(_ draft: LibraryDraft) -> [LibraryDraft.ModelSource] {
        draft.modelSource == .velune ? [.inherit, .native, .velune] : [.inherit, .native]
    }

    private func modelOptions(_ draft: LibraryDraft) -> [String] {
        [L10n.text("沿用父会话"), L10n.text("原生模型 ID")] + (draft.modelSource == .velune ? [L10n.text("已删除的模型")] : [])
    }

    private func modelIndex(_ draft: LibraryDraft) -> Int { modelSources(draft).firstIndex(of: draft.modelSource) ?? 0 }

    // MARK: MCP

    private func mcpSections(_ draft: LibraryDraft) -> [Section] {
        var result = [Section(id: .content, rows: [LibraryEditorRow(.segment(title: L10n.text("编辑方式"), options: [L10n.text("表单"), "JSON"], selected: showsJSON ? 1 : 0) { [weak self] index in
            self?.setJSON(index == 1)
        })])]
        if showsJSON {
            result.append(Section(id: .extra, footer: L10n.text("可粘贴单个服务器声明。JSON 中的环境变量和请求头可能包含密钥。"), rows: [LibraryEditorRow(.json)]))
            return result
        }
        var transport: [LibraryEditorRow] = [LibraryEditorRow(.segment(title: L10n.text("传输"), options: [L10n.text("本地进程（stdio）"), "HTTP"], selected: draft.isHTTP ? 1 : 0) { [weak self] index in
            self?.edit { $0.isHTTP = index == 1 }
            self?.rebuild()
        })]
        if draft.isHTTP {
            transport.append(LibraryEditorRow(.field(title: L10n.text("地址"), path: \.url, placeholder: "https://", monospaced: true)))
        } else {
            transport += [LibraryEditorRow(.field(title: L10n.text("命令"), path: \.command, placeholder: nil, monospaced: true)),
                          LibraryEditorRow(.text(label: L10n.text("参数（每行一个）"), path: \.arguments, height: 70, monospaced: true)),
                          LibraryEditorRow(.field(title: L10n.text("工作目录"), path: \.cwd, placeholder: L10n.text("可选，绝对路径"), monospaced: true))]
        }
        transport.append(LibraryEditorRow(.field(title: L10n.text("超时（秒）"), path: \.timeout, placeholder: L10n.text("可选"), monospaced: false)))
        result.append(Section(id: .extra, rows: transport))
        var pairs: [LibraryEditorRow] = draft.pairs.indices.map { index in
            LibraryEditorRow(.pair(index), remove: { [weak self] in
                self?.edit { if $0.pairs.indices.contains(index) { $0.pairs.remove(at: index) } }
                self?.rebuild()
            })
        }
        pairs.append(.plain(L10n.text("添加"), symbol: "plus.circle", tint: .action, perform: { [weak self] in
            self?.edit { $0.pairs.append(LibraryKeyValue(key: "", value: "")) }
            self?.rebuild()
        }))
        pairs.append(LibraryEditorRow(.toggle(title: L10n.text("显示值"), on: revealsSecrets) { [weak self] on in
            self?.revealsSecrets = on
            self?.rebuild()
        }))
        result.append(Section(id: .extra, title: draft.isHTTP ? L10n.text("请求头") : L10n.text("环境变量"), rows: pairs))
        return result
    }

    private func setJSON(_ on: Bool) {
        guard let session else { return }
        if on {
            jsonText = session.draft.mcpJSON
            jsonNote = nil
        } else if session.invalidJSON != nil {
            // Structured fields would silently drop the unparsed text, so the form waits for valid JSON.
            rebuild()
            return
        } else {
            jsonNote = nil
        }
        showsJSON = on
        rebuild()
    }

    /// Parsing belongs to Rust; the draft only follows text it accepted.
    func jsonEdited(_ text: String) {
        jsonText = text
        library.update(key) { session in
            switch session.draft.applyMCPJSON(text) {
            case .success(let ignored):
                session.invalidJSON = nil
                jsonNote = ignored.isEmpty ? nil : L10n.text("已忽略不支持的字段：{value}", ignored.joined(separator: L10n.text("、")))
            case .failure(let failure):
                session.invalidJSON = failure.message
            }
        }
    }

    // MARK: Skills

    private func skillSections(_ draft: LibraryDraft) -> [Section] {
        var rows: [LibraryEditorRow] = draft.skillFiles.map { file in
            let detail: String? = file.isBinary ? L10n.text("二进制文件（{value} 字节）", file.bytes.count) : file.executable ? L10n.text("可执行") : nil
            return .plain(file.path.isEmpty ? L10n.text("未命名") : file.path, detail: detail, symbol: file.isBinary ? "doc.zipper" : "doc.text", disclosure: true, perform: { [weak self] in
                self?.openFile(file.id)
            }, remove: { [weak self] in
                self?.edit { $0.skillFiles.removeAll { $0.id == file.id } }
                self?.rebuild()
            })
        }
        rows.append(.plain(L10n.text("添加文件"), symbol: "plus.circle", tint: .action, perform: { [weak self] in
            let file = LibrarySkillFile(path: L10n.text("新文件.md"), text: "")
            self?.edit { $0.skillFiles.append(file) }
            self?.rebuild()
            self?.openFile(file.id)
        }))
        return [Section(id: .content, title: L10n.text("技能文件"), rows: rows)]
    }

    private func openFile(_ id: UUID) {
        navigationController?.pushViewController(LibrarySkillFileController(library: library, key: key, fileID: id), animated: true)
    }
}
