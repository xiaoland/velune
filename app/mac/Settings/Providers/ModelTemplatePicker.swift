import AppKit
import VeluneBindings

@MainActor final class ModelTemplatePickerController: NSViewController {
    static let draftSize = NSSize(width: 530, height: 430)
    enum Mode {
        case library
        case draft(([ModelTemplate]) -> Void)
    }

    private enum Source: Int {
        case saved, catalog
    }

    private struct Candidate {
        let template: ModelTemplate
        let catalog: CatalogModel?
        var id: String { catalog?.id ?? template.id }
        var title: String { catalog?.name ?? template.name }
        var source: String { catalog?.sourceProviderName ?? L10n.text("已保存的模板") }
    }

    private let store: DeviceStore
    private let mode: Mode
    typealias CatalogRead = PublicModelCatalog.Read

    private let close: () -> Void
    private let readCatalog: CatalogRead?
    private var source: Source
    private var catalog: PublicModelCatalog { store.publicModelCatalog }
    private var candidates: [Candidate] = []
    private var search = ""
    private var addedCount = 0
    private var saving = false
    private let details = ToolUI.label("", secondary: true, lines: 0)
    private let list = AnalyticsTable([.init(L10n.text("模型"), 160), .init(L10n.text("来源"), 145),
        .init(L10n.text("模型 ID"), 160)], label: L10n.text("模型模板"), multiple: true)
    private let refreshFeedback = ReloadFeedback()
    private lazy var refresh = ToolButton(L10n.text("拉取目录")) { [weak self] in self?.fetch(manual: true) }
    private lazy var add = ToolButton(addTitle, key: "\r") { [weak self] in self?.apply() }
    private lazy var observation = ToolObservation { [weak self] in self?.updateCandidates() }

    init(store: DeviceStore, mode: Mode, dismiss: @escaping () -> Void, readCatalog: CatalogRead? = nil) {
        self.store = store
        self.mode = mode
        close = dismiss
        self.readCatalog = readCatalog
        if case .library = mode { source = .catalog } else { source = .saved }
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    private var addTitle: String {
        if case .library = mode { return L10n.text("添加所选模板") }
        return L10n.text("添加到模型草稿")
    }

    override func loadView() {
        let query = ProviderSettingsLayout.field(L10n.text("搜索模型或提供商"), "", prompt: L10n.text("搜索模型或提供商")) { [weak self] value in
            self?.search = value
            self?.updateCandidates()
        }
        let picker = ToolPicker([L10n.text("已保存的模板"), L10n.text("公开模型目录")], selected: source.rawValue) { [weak self] index in
            guard let self, let source = Source(rawValue: index), source != self.source else { return }
            self.source = source
            list.table.deselectAll(nil)
            updateCandidates()
            if source == .catalog { fetchIfNeeded() }
        }
        picker.setAccessibilityLabel(L10n.text("模板来源"))
        if case .library = mode { picker.isHidden = true }
        let heading = ToolUI.heading(picker.isHidden ? L10n.text("公开模型目录") : L10n.text("从模板中选取"))
        let header = ToolUI.column([ToolUI.row(heading, NSView(), picker), query])
        for child in header.arrangedSubviews { ToolUI.width(child, in: header) }
        let done = ToolButton(L10n.text("完成"), key: "\u{1b}") { [weak self] in self?.close() }
        let footer = ToolUI.column([details, ToolUI.row(refresh, NSView(), done, add)])
        for child in footer.arrangedSubviews { ToolUI.width(child, in: footer) }
        list.selectionChanged = { [weak self] in self?.updateActions() }
        view = ProviderSettingsLayout.page(list.scroll, header: header, footer: footer)
        observation.watch(store)
        observation.watch(catalog)
        updateCandidates()
        if source == .catalog { fetchIfNeeded() }
    }

    private var offline: Bool { readCatalog == nil && (store.isPreview || store.transport == nil) }

    private func fetchIfNeeded() {
        if catalog.models == nil && catalog.failure == nil { fetch() }
    }

    private func fetch(manual: Bool = false) {
        guard !offline, !catalog.reading else { return }
        if manual {
            guard refreshFeedback.phase != .reading else { return }
            refreshFeedback.begin()
        }
        catalog.load(using: readCatalog ?? store.fetchPublicModelCatalog)
        updateActions()
    }

    private func updateCandidates() {
        if !catalog.reading { refreshFeedback.finish(succeeded: catalog.failure == nil && catalog.models != nil) }
        let all: [Candidate]
        if source == .catalog {
            all = (catalog.models ?? []).map { Candidate(template: $0.template, catalog: $0) }
        } else {
            all = store.modelTemplates.map { Candidate(template: $0, catalog: nil) }
        }
        candidates = all.filter {
            search.isEmpty || "\($0.title) \($0.template.suggestedProviderModelId) \($0.source)".localizedCaseInsensitiveContains(search)
        }
        list.update(candidates.map { [$0.title, $0.source, $0.template.suggestedProviderModelId] }, ids: candidates.map(\.id))
        updateActions()
    }

    private func updateActions() {
        let selected = list.table.selectedRowIndexes
        let showsCatalog = source == .catalog
        refresh.isHidden = !showsCatalog
        refresh.observeFeedback(refreshFeedback)
        refresh.title = catalog.failure != nil ? L10n.text("重试读取") : catalog.models != nil ? L10n.text("重新拉取") : L10n.text("拉取目录")
        let unavailable = offline ? L10n.text("公开目录暂不可用。") : catalog.reading ? L10n.text("正在读取目录。") : nil
        ProviderSettingsLayout.disabled(refresh, when: unavailable)
        let libraryOffline: Bool
        if case .library = mode { libraryOffline = offline } else { libraryOffline = false }
        ProviderSettingsLayout.disabled(add, when: saving ? L10n.text("正在处理配置。") :
            libraryOffline ? L10n.text("需要已连接的执行设备。") : selected.isEmpty ? L10n.text("请勾选模型模板。") : nil)
        if showsCatalog, let unavailable { details.stringValue = unavailable }
        else if showsCatalog, let failure = catalog.failure { details.stringValue = failure }
        else if showsCatalog, selected.count == 1, candidates.indices.contains(list.table.selectedRow), let model = candidates[list.table.selectedRow].catalog {
            details.stringValue = L10n.text("{0}，上下文 {1}，输出上限 {2}", model.sourceProviderID,
                model.contextWindow.map { TokenCount.format($0) } ?? L10n.text("未知"),
                model.maxOutputTokens.map { TokenCount.format($0) } ?? L10n.text("未知"))
            if let levels = model.reasoningLevels {
                details.stringValue += L10n.text("，推理强度 {value}", levels.joined(separator: L10n.text("、")))
            }
        } else if showsCatalog && catalog.models?.isEmpty != false { details.stringValue = L10n.text("尚无目录内容，可重新拉取。") }
        else if !showsCatalog && store.modelTemplates.isEmpty { details.stringValue = L10n.text("尚无模型模板") }
        else if candidates.isEmpty { details.stringValue = L10n.text("没有匹配的模板") }
        else if addedCount > 0 { details.stringValue = L10n.text("已添加 {value} 个模型", addedCount) }
        else if showsCatalog { details.stringValue = L10n.text("从目录复制可编辑的模板。请按提供商文档核对协议、服务地址和模型能力。") }
        else { details.stringValue = "" }
        details.isHidden = details.stringValue.isEmpty
    }

    private func apply() {
        let values = list.table.selectedRowIndexes.compactMap { candidates.indices.contains($0) ? candidates[$0].template : nil }
        guard add.isEnabled, !values.isEmpty else { return }
        switch mode {
        case .draft(let addTemplates):
            addTemplates(values)
            didAdd(values.count)
        case .library:
            saving = true
            updateActions()
            store.saveTemplates(values) { [weak self] count in self?.didAdd(count) }
        }
    }

    private func didAdd(_ count: Int) {
        saving = false
        addedCount += count
        list.table.deselectAll(nil)
        updateActions()
    }
}
