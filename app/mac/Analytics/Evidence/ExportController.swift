import AppKit
import UniformTypeIdentifiers
import VeluneBindings

@MainActor
final class ExportController: AnalyticsPage {
    private enum Target {
        case diagnostic(EvidenceQuery)
        case trajectory(runtime: String, conversation: String)
    }

    private let target: Target
    private let label: String
    private let summary = AnalyticsPage.label("")
    private let diagnostics = AnalyticsPage.label("")
    private let preview = NSScrollView()
    private let previewBody = NSView()
    private let text = NSTextView()
    private let spacer = NSView()
    private let retryFeedback = ReloadFeedback()
    private var exportFailed = false
    private lazy var retryObservation = ToolObservation { [weak self] in
        guard let self else { return }
        retry.isHidden = !exportFailed && retryFeedback.phase == .idle
    }
    private var options = TrajectoryExportOptions()
    private(set) var json: String?
    private lazy var disclosure = DisclosureRow(L10n.text("JSON 预览")) { [weak self] in self?.togglePreview() }
    private lazy var save = Self.button(L10n.text("存储 JSON…")) { [weak self] in self?.saveJSON() }
    private lazy var copy = Self.button(L10n.text("复制 JSON")) { [weak self] in self?.copyJSON() }
    private lazy var retry = Self.button(L10n.text("重试")) { [weak self] in
        guard let self, retryFeedback.phase != .reading else { return }
        retryFeedback.begin()
        refresh()
    }

    override var pageTitle: String {
        switch target { case .diagnostic: L10n.text("导出执行诊断"); case .trajectory: L10n.text("导出会话轨迹") }
    }

    init(_ analytics: AnalyticsStore, query: EvidenceQuery, label: String) {
        target = .diagnostic(query)
        self.label = label
        super.init(analytics, scope: query.scope)
    }
    init(_ analytics: AnalyticsStore, scope: ObservedScope, runtimeID: String, conversationID: String, label: String) {
        target = .trajectory(runtime: runtimeID, conversation: conversationID)
        self.label = label
        super.init(analytics, scope: scope)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        let window: String
        switch target {
        case .diagnostic: window = scope.displayRange
        case .trajectory: window = L10n.text("完整会话轨迹，按导出限额截断")
        }
        heading(pageTitle, detail: "\(label)\n\(window)")
        if case .trajectory = target {
            add(Self.row([
                ToolToggle(L10n.text("包含推理"), checked: options.includeReasoning) { [weak self] enabled in
                    self?.options.includeReasoning = enabled
                    self?.refresh()
                },
                ToolToggle(L10n.text("脱敏本地路径"), checked: options.redactPaths) { [weak self] enabled in
                    self?.options.redactPaths = enabled
                    self?.refresh()
                },
            ]), fill: false)
        }
        add(summary)
        diagnostics.isSelectable = true
        add(diagnostics)
        add(Self.row([copy, save]), fill: false)
        add(status)
        retry.isHidden = true
        retry.observeFeedback(retryFeedback)
        retryObservation.watch(retryFeedback)
        add(retry, fill: false)
        add(disclosure)
        disclosure.setExpanded(false)
        text.isEditable = false
        text.setAccessibilityLabel(L10n.text("导出 JSON"))
        text.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        text.isVerticallyResizable = true
        text.autoresizingMask = .width
        text.textContainer?.widthTracksTextView = true
        preview.documentView = text
        preview.hasVerticalScroller = true
        preview.borderType = .bezelBorder
        preview.translatesAutoresizingMaskIntoConstraints = false
        previewBody.addSubview(preview)
        NSLayoutConstraint.activate([
            preview.leadingAnchor.constraint(equalTo: previewBody.leadingAnchor, constant: DisclosureGlyph.indent),
            preview.trailingAnchor.constraint(equalTo: previewBody.trailingAnchor),
            preview.topAnchor.constraint(equalTo: previewBody.topAnchor),
            preview.bottomAnchor.constraint(equalTo: previewBody.bottomAnchor),
        ])
        add(previewBody)
        add(spacer)
        previewBody.isHidden = true
        refresh()
    }

    override func refresh() {
        status.stringValue = L10n.text("正在生成 JSON…")
        for button in [disclosure as NSButton, save, copy] {
            button.isEnabled = false
            button.toolTip = L10n.text("等待生成导出内容")
        }
        switch target {
        case .diagnostic(let query):
            pageRead.load(.export(query: query), using: analytics.read) { [weak self] result in
                guard let self else { return }
                switch result {
                case .success(.export(let output)):
                    let envelope = (try? JSONSerialization.jsonObject(with: Data(output.json.utf8))) as? [String: Any]
                    let schema = (envelope?["schema"] as? String).map { L10n.text("格式 {value}\n", $0) } ?? ""
                    setJSON(output.json, description: schema + L10n.text("包含 {0} / {1} 条匹配记录", output.included, output.matched) +
                            (output.truncated ? L10n.text("，已达到导出上限") : L10n.text("，完整")))
                case .success: showError(L10n.text("未收到执行诊断。"))
                case .failure(let error): showError(L10n.diagnostic(error.localizedDescription))
                }
            }
        case let .trajectory(runtime, conversation):
            pageRead.load(.init(runtimeID: runtime, conversationID: conversation, options: options),
                          using: analytics.trajectory) { [weak self] result in
                guard let self else { return }
                switch result {
                case .failure(let error): showError(L10n.diagnostic(error.localizedDescription))
                case .success(let output):
                    let completeness = output.truncated ? L10n.text("已达到导出上限") : L10n.text("完整")
                    setJSON(output.json, description: L10n.text("格式 {value}\n", output.schemaVersion) +
                            L10n.text("来源 {0}，{1} 条记录，{2} 字符，约 {3} Token，{4}", output.source, output.recordCount, output.json.count.formatted(), AnalyticsFormat.tokens(output.approxTokens), completeness),
                            messages: output.diagnostics)
                }
            }
        }
    }

    private func showError(_ message: String) {
        exportFailed = true
        retryFeedback.finish(succeeded: false)
        status.stringValue = message
        retry.isHidden = false
    }

    private func setJSON(_ value: String, description: String, messages: [String] = []) {
        exportFailed = false
        retry.isHidden = retryFeedback.phase == .idle
        retryFeedback.finish(succeeded: true)
        json = value
        summary.stringValue = description
        summary.isHidden = false
        diagnostics.stringValue = messages.joined(separator: "\n")
        diagnostics.isHidden = messages.isEmpty
        status.stringValue = ""
        if !previewBody.isHidden { text.string = value }
        for button in [disclosure as NSButton, save, copy] { button.isEnabled = true; button.toolTip = nil }
    }

    func togglePreview() {
        previewBody.isHidden.toggle()
        spacer.isHidden = !previewBody.isHidden
        disclosure.setExpanded(!previewBody.isHidden, animated: true)
        if !previewBody.isHidden { text.string = json ?? "" }
    }

    private func copyJSON() {
        guard let json else { return }
        NSPasteboard.general.clearContents()
        status.stringValue = NSPasteboard.general.setString(json, forType: .string) ? L10n.text("已复制 JSON") : L10n.text("复制失败，请重试。")
    }

    private func saveJSON() {
        guard let window = view.window, let json, NSApp.activationPolicy() != .prohibited else { return }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.json]
        switch target {
        case .diagnostic: panel.nameFieldStringValue = "execution-diagnostic.json"
        case .trajectory: panel.nameFieldStringValue = "conversation-trajectory.json"
        }
        panel.beginSheetModal(for: window) { [weak self] response in
            guard response == .OK, let target = panel.url else { return }
            do {
                try Self.writeJSON(json, to: target)
                self?.status.stringValue = L10n.text("已存储 JSON")
            } catch {
                self?.status.stringValue = L10n.diagnostic(error.localizedDescription)
            }
        }
    }

    static func writeJSON(_ json: String, to target: URL) throws {
        try Data(json.utf8).write(to: target, options: .atomic)
    }
}
