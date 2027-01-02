import AppKit
import VeluneBindings

@MainActor final class ResourceImportController: NSViewController {
    private struct Candidate: Sendable {
        let kind: RuntimeResourceKind
        let path: String
        let template: ResourceTemplate
        let notes: [String]
        let clashes: Bool
        var id: String { "\(kind)/\(path)" }
    }

    private let library: ResourceLibraryModel
    private let dismiss: () -> Void
    private var runtimes: [ResourceRuntime] = []
    private var runtimeID: String?
    private var loadGeneration = 0
    private lazy var picker = ToolPicker([], selected: -1) { [weak self] index in
        guard let self, runtimes.indices.contains(index) else { return }
        runtimeID = runtimes[index].runtimeId
        load()
    }
    private var candidates: [Candidate]?
    private var chosen = Set<String>()
    private var result: String?
    private var skipped: [String] = []
    private var requestedEntries: [UnmanagedRuntimeResource]?
    private var retrying = false
    private var renderedCaptions: [String] = []
    private var adopt = false
    private lazy var mode = ToolPicker([L10n.text("仅收录副本"), L10n.text("接管并同步原生配置")], selected: 0) { [weak self] index in
        self?.adopt = index == 1
        self?.result = nil
        self?.validate()
    }
    private var observation: ToolObservation?
    private let pane = NSView()
    private let status = ToolUI.label(secondary: true, lines: 0)
    private lazy var commit = ToolButton(L10n.text("导入")) { [weak self] in self?.importChosen() }
    private lazy var selectAll = ToolToggle(L10n.text("全选"), checked: false) { [weak self] _ in self?.toggleAll() }
    private lazy var close = ToolButton(L10n.text("取消"), key: "\u{1b}", perform: dismiss)
    private var available: Set<String> { Set((candidates ?? []).filter { !$0.clashes }.map(\.id)) }

    init(library: ResourceLibraryModel, dismiss: @escaping () -> Void) {
        self.library = library
        self.dismiss = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        syncRuntimes()
        let selector = ToolUI.form([(L10n.text("代理"), picker), (L10n.text("导入方式"), mode)])
        selectAll.allowsMixedState = true
        let footer = ToolUI.row(NSView(), close, commit)
        let stack = ToolUI.column([ToolUI.heading(L10n.text("从代理导入")), selector, selectAll, pane, status, footer])
        ToolUI.pin(stack, in: view, inset: 16)
        for row in [selector, pane, status, footer] { ToolUI.width(row, in: stack) }
        let changes = ToolObservation { [weak self] in self?.catalogChanged() }
        changes.watch(library)
        observation = changes
        load()
    }

    private func syncRuntimes() {
        runtimes = library.catalog.runtimes
        if !runtimes.contains(where: { $0.runtimeId == runtimeID }) { runtimeID = runtimes.first?.runtimeId }
        picker.replace(runtimes.map(\.name), selected: runtimes.firstIndex { $0.runtimeId == runtimeID } ?? -1)
    }

    private func load(preserveResult: Bool = false) {
        loadGeneration += 1
        let generation = loadGeneration
        requestedEntries = nil
        candidates = nil
        skipped = []
        chosen = []
        if !preserveResult { result = nil }
        guard let runtimeID else { requestedEntries = []; candidates = []; render(); return }
        guard library.isLoaded else { render(); return }
        let entries = sources.flatMap(\.items)
        requestedEntries = entries
        guard !entries.isEmpty else { candidates = []; render(); return }
        let catalog = library.catalog
        library.run({ transport in
            var failures: [String] = []
            let imported = entries.compactMap { entry -> Candidate? in
                do {
                    let item = try transport.importRuntimeResource(runtimeID: runtimeID, kind: entry.kind, path: entry.path)
                    return Candidate(kind: entry.kind, path: entry.path, template: item.template,
                                     notes: item.notes, clashes: catalog.summary(named: item.template.name, kind: entry.kind) != nil)
                } catch {
                    failures.append(L10n.text("{0}：{1}", entry.path, ResourceFailure(error).message))
                    return nil
                }
            }
            return (imported, failures)
        }) { [weak self] list, failures in
            guard let self, runtimeID == self.runtimeID, generation == loadGeneration else { return }
            candidates = list
            skipped = failures
            chosen = Set(list.filter { !$0.clashes && $0.notes.isEmpty }.map(\.id))
            render()
        }
        render()
    }

    private var sources: [ResourceSourceObservation] {
        library.catalog.sources.filter { $0.runtimeId == runtimeID }
    }

    private func retry() {
        retrying = true
        library.reload(manual: true)
    }

    private func catalogChanged() {
        let previousRuntime = runtimeID
        syncRuntimes()
        if library.isLoaded && !library.isRefreshing && !library.isWorking && (retrying || previousRuntime != runtimeID || requestedEntries != sources.flatMap(\.items)) {
            retrying = false
            load(preserveResult: previousRuntime == runtimeID)
        } else if renderedCaptions != sources.compactMap(\.caption) { render() }
        else { validate() }
    }

    private func render() {
        renderedCaptions = sources.compactMap(\.caption)
        var rows: [NSView] = []
        for kind in RuntimeResourceKind.templateKinds {
            let group = (candidates ?? []).filter { $0.kind == kind }
            let source = sources.first { $0.kind == kind }
            if !group.isEmpty || source?.caption != nil {
                rows.append(ToolUI.heading(kind.templateTitle))
                for candidate in group {
                    let toggle = ToolToggle(candidate.path, checked: chosen.contains(candidate.id)) { [weak self] value in
                        if value { self?.chosen.insert(candidate.id) } else { self?.chosen.remove(candidate.id) }
                        self?.validate()
                    }
                    toggle.isEnabled = !candidate.clashes
                    rows.append(toggle)
                    if candidate.clashes {
                        rows.append(ToolUI.label(L10n.text("已有同名的“{value}”。请在代理内容列表逐项处理。", candidate.template.name), secondary: true, lines: 0))
                    } else if !candidate.notes.isEmpty {
                        rows.append(ToolUI.label(L10n.text("无法带入：{value}", candidate.notes.map(L10n.diagnostic).joined(separator: L10n.text("；"))), secondary: true, lines: 0))
                    }
                }
                if let caption = source?.caption {
                    if source?.failure != nil {
                        rows.append(ReadFailureView(title: caption, detail: nil, retryDisabled: library.isRefreshing) { [weak self] in self?.retry() })
                    } else { rows.append(ToolUI.label(caption, secondary: true, lines: 0)) }
                }
            }
        }
        rows += skipped.map { message in
            ReadFailureView(title: message, detail: nil, retryDisabled: library.isRefreshing) { [weak self] in self?.retry() }
        }
        if let error = library.readFailure {
            rows.append(ReadFailureView(title: L10n.text("无法读取资源库"), detail: error, retryDisabled: library.isRefreshing) { [weak self] in self?.retry() })
        } else if candidates == nil || !library.isLoaded {
            rows.append(ToolUI.label(L10n.text("正在读取代理内容…"), secondary: true))
        } else if runtimes.isEmpty {
            rows.append(ToolUI.label(L10n.text("还没有代理。"), secondary: true))
        } else if rows.isEmpty {
            rows.append(ToolUI.label(L10n.text("没有可导入的内容"), secondary: true))
        }
        let stack = ToolUI.column(rows)
        for row in rows { ToolUI.width(row, in: stack) }
        ToolUI.replace(pane, with: ToolUI.scroll(stack, inset: 7))
        validate()
    }

    private func toggleAll() {
        chosen = chosen == available ? [] : available
        render()
    }

    private func validate() {
        mode.isEnabled = !library.isWorking
        commit.title = adopt ? L10n.text("接管 {value} 项…", chosen.count) : L10n.text("收录 {value} 项", chosen.count)
        commit.isEnabled = !chosen.isEmpty && !library.isWorking
        commit.isHidden = available.isEmpty
        close.title = result != nil || available.isEmpty ? L10n.text("完成") : L10n.text("取消")
        selectAll.isHidden = available.count < 2
        selectAll.state = chosen.isEmpty ? .off : chosen == available ? .on : .mixed
        selectAll.isEnabled = !available.isEmpty && !library.isWorking
        status.stringValue = library.failure ?? result ?? (adopt ? L10n.text("导入的内容会继续启用于该代理，并按资源库格式重写。") :
            L10n.text("原生配置保持不变，代理仍会读取它。副本可包含凭据，请核对选项。"))
    }

    private func importChosen() {
        guard let runtimeID else { return }
        let picked = (candidates ?? []).filter { chosen.contains($0.id) }
        if adopt {
            ToolUI.confirm(in: view.window, title: L10n.text("接管并同步原生配置"),
                           detail: L10n.text("导入的内容会继续启用于该代理，并按资源库格式重写。"),
                           action: L10n.text("接管并同步")) { [weak self] in self?.apply(picked, runtimeID: runtimeID, adopt: true) }
        } else { apply(picked, runtimeID: runtimeID, adopt: false) }
    }

    private func apply(_ picked: [Candidate], runtimeID: String, adopt: Bool) {
        library.run({ transport in
            var failures: [String: String] = [:]
            var added: Set<String> = []
            for candidate in picked {
                do {
                    let receipt: ResourceSaveResult
                    if adopt {
                        receipt = try transport.adoptRuntimeResource(runtimeID: runtimeID, kind: candidate.kind, path: candidate.path)
                    } else {
                        receipt = try transport.saveResourceTemplate(candidate.template)
                    }
                    added.insert(candidate.id)
                    if let detail = receipt.reports.compactMap(\.incompleteDetail).first {
                        failures[candidate.id] = L10n.text("{0}：{1}", candidate.path, detail)
                    }
                }
                catch { failures[candidate.id] = L10n.text("{0}：{1}", candidate.path, ResourceFailure(error).message) }
            }
            return (added, failures)
        }) { [weak self] receipt in
            guard let self, self.runtimeID == runtimeID else { return }
            result = ([L10n.text("已导入 {value} 项。", receipt.0.count)] + receipt.1.values.sorted()).joined(separator: "\n")
            candidates?.removeAll { receipt.0.contains($0.id) }
            chosen = []
            render()
        }
    }
}
