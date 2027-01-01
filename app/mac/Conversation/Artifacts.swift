import AppKit
import CryptoKit
import Combine
import WebKit

struct ArtifactDocument: Codable, Equatable, Identifiable {
    enum Kind: String, Codable { case mermaid }
    let id: String
    let kind: Kind
    let source: String
    let conversationID: String?
    let sourceID: String
    var title: String { switch kind { case .mermaid: L10n.text("Mermaid 图表") } }

    static func mermaid(source: String, conversationID: String?, sourceID: String) -> Self {
        let digest = SHA256.hash(data: Data(source.utf8)).map { String(format: "%02x", $0) }.joined()
        return Self(id: "\(conversationID ?? ""):\(sourceID):\(digest)", kind: .mermaid, source: source, conversationID: conversationID, sourceID: sourceID)
    }
}

@MainActor final class ArtifactTab: EditorTab {
    let document: ArtifactDocument
    @Published var showsSource = false
    init(id: UUID = UUID(), document: ArtifactDocument) { self.document = document; super.init(id: id) }
    override var title: String { document.title }
}

@MainActor final class ArtifactViewController: NSViewController, WKNavigationDelegate {
    private let tab: ArtifactTab
    private weak var sheetModel: ConversationWindowModel?
    private let content = NSView()
    private let segments = NSSegmentedControl(labels: [L10n.text("图表"), L10n.text("源代码")], trackingMode: .selectOne, target: nil, action: nil)
    private var sourceView: NSScrollView?
    private var webView: WKWebView?
    private var failure: ReadFailureView?
    private var watch: AnyCancellable?

    init(tab: ArtifactTab, sheetIn model: ConversationWindowModel? = nil) {
        self.tab = tab
        sheetModel = model
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let stack = NSStackView()
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 0
        view = stack
        if let sheetModel {
            stack.widthAnchor.constraint(equalToConstant: 820).isActive = true
            stack.heightAnchor.constraint(equalToConstant: 600).isActive = true
            addRow(sheetHeader(sheetModel), to: stack)
        }

        segments.setAccessibilityLabel(L10n.text("显示"))
        segments.target = self
        segments.action = #selector(selectRepresentation)
        let copy = ConversationActionButton(L10n.text("复制源代码")) { [weak self] in
            guard let self else { return }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(tab.document.source, forType: .string)
        }
        copy.isBordered = false
        let controls = NSStackView(views: [segments, NSView(), copy])
        controls.edgeInsets = NSEdgeInsets(top: 8, left: 10, bottom: 8, right: 10)
        addRow(controls, to: stack)
        let divider = NSBox()
        divider.boxType = .separator
        addRow(divider, to: stack)
        addRow(content, to: stack)
        showSource(tab.showsSource)
        watch = tab.$showsSource.removeDuplicates().dropFirst().sink { [weak self] value in
            self?.showSource(value)
        }
    }

    private func addRow(_ row: NSView, to stack: NSStackView) {
        stack.addArrangedSubview(row)
        row.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
    }

    private func sheetHeader(_ model: ConversationWindowModel) -> NSView {
        let handle = TabItemView(tab: tab, bar: nil, model: model)
        handle.selected = true
        handle.refresh()
        handle.widthAnchor.constraint(equalToConstant: 200).isActive = true
        handle.heightAnchor.constraint(equalToConstant: PaneChrome.barHeight).isActive = true
        handle.toolTip = L10n.text("拖到标签栏、分屏或窗口外")
        let move = ConversationActionButton(L10n.text("移到标签页")) { [weak model] in model?.moveArtifactSheetToTab() }
        let detach = ConversationActionButton(L10n.text("移到新窗口")) { [weak model] in model?.moveArtifactSheetToWindow() }
        let close = ConversationActionButton(L10n.text("关闭")) { [weak model] in model?.closeArtifactSheet() }
        close.keyEquivalent = "\u{1b}"
        let row = NSStackView(views: [handle, NSView(), move, detach, close])
        row.edgeInsets = NSEdgeInsets(top: 8, left: 10, bottom: 8, right: 10)
        return row
    }

    @objc private func selectRepresentation() {
        tab.showsSource = segments.selectedSegment == 1
    }

    private func showSource(_ show: Bool) {
        segments.selectedSegment = show ? 1 : 0
        if show, sourceView == nil {
            let source = makeSourceView()
            content.fill(with: source)
            sourceView = source
        } else if !show, webView == nil {
            loadDiagram()
        }
        sourceView?.isHidden = !show
        webView?.isHidden = show
        failure?.isHidden = show
    }

    private func makeSourceView() -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        if let text = scroll.documentView as? NSTextView {
            let appearance = AppearancePreferences.shared.values
            text.isEditable = false
            text.isRichText = false
            text.isHorizontallyResizable = true
            text.autoresizingMask = [.height]
            text.textContainerInset = NSSize(width: 16, height: 16)
            text.textContainer?.widthTracksTextView = false
            text.textContainer?.containerSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
            text.string = tab.document.source
            text.font = .monospacedSystemFont(ofSize: 13 * appearance.codeScale, weight: .regular)
        }
        return scroll
    }

    private func loadDiagram() {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        let web = WKWebView(frame: .zero, configuration: configuration)
        web.navigationDelegate = self
        web.allowsMagnification = true
        webView = web
        content.fill(with: web)
        if let page = Bundle.main.url(forResource: "viewer", withExtension: "html", subdirectory: "Artifacts") {
            web.loadFileURL(page, allowingReadAccessTo: page.deletingLastPathComponent())
        } else {
            showDiagramFailure(L10n.text("找不到随应用安装的图表渲染器。"))
        }
    }

    private func showDiagramFailure(_ message: String?) {
        failure?.removeFromSuperview()
        failure = nil
        guard let message else { return }
        let notice = ReadFailureView(title: L10n.text("无法显示图表"), detail: message)
        notice.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(notice)
        NSLayoutConstraint.activate([
            notice.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            notice.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 16),
            notice.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -16)
        ])
        notice.isHidden = segments.selectedSegment == 1
        failure = notice
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        let labels = ["title": tab.document.title, "failure": L10n.text("无法显示图表"),
                      "language": L10n.language.resolved.rawValue]
        webView.callAsyncJavaScript("await renderArtifact(source, labels)",
                                    arguments: ["source": tab.document.source, "labels": labels],
                                    in: nil, in: .page) { [weak self] result in
            switch result {
            case .success: self?.showDiagramFailure(nil)
            case .failure(let error): self?.showDiagramFailure(error.localizedDescription)
            }
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        showDiagramFailure(error.localizedDescription)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        showDiagramFailure(error.localizedDescription)
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        decisionHandler(action.navigationType == .other && action.request.url?.isFileURL == true ? .allow : .cancel)
    }
}
