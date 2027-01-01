import AppKit
import VeluneBindings

extension ExecutableFailure {
    var field: ExecutableField? {
        switch self {
        case .pinnedPathMissing(let field, _), .notExecutable(let field, _), .searchNotFound(let field, _),
             .versionOutOfRange(let field, _, _, _), .nodeMissing(let field, _),
             .nodeVersionUnsupported(let field, _, _, _), .probeTimeout(let field, _),
             .installationInvalid(let field, _, _, _), .versionProbeFailed(let field, _, _):
            field
        case .authenticationRequired, .unknown: nil
        }
    }

    var descriptionForSettings: String {
        switch self {
        case .pinnedPathMissing(_, let path): L10n.text("固定的程序路径已失效：{value}", path)
        case .notExecutable(_, let path): L10n.text("所选文件无法执行：{value}", path)
        case .searchNotFound(_, let command): L10n.text("在搜索路径中找不到 {value}", command)
        case .versionOutOfRange(_, _, let detected, let supported),
             .nodeVersionUnsupported(_, _, let detected, let supported):
            L10n.text("检测到版本 {0}，需要 {1}", detected, supported)
        case .nodeMissing: L10n.text("找不到 Node")
        case .probeTimeout: L10n.text("探测程序超时")
        case .installationInvalid, .versionProbeFailed: L10n.text("无法验证程序安装")
        case .authenticationRequired: L10n.text("请登录后读取会话")
        case .unknown: L10n.text("无法读取会话历史")
        }
    }
}

extension ExecutableField {
    var settingKey: String { self == .binary ? "binary" : "nodeBinary" }
}

extension HarnessExecutableHealth {
    var redetectField: ExecutableField? {
        guard case .unavailable(let reason, let actions, _, _, _) = self, actions.contains(.redetect) else { return nil }
        return reason.field
    }
}

@MainActor
final class ExecutableCandidatesView: NSStackView {
    init(candidates: [ExecutableCandidate], dismiss: @escaping () -> Void, apply: @escaping (String) -> Void) {
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .width
        spacing = 4
        let results = ToolUI.column(candidates.map { candidate in
            let title = ToolUI.label(candidate.path, lines: 1)
            title.toolTip = candidate.path
            let detail = ToolUI.label(candidate.reason?.descriptionForSettings ?? candidate.version ?? L10n.text("已就绪"), secondary: true)
            let button = SettingsControls.button(L10n.text("应用此路径")) { apply(candidate.path) }
            button.isEnabled = candidate.supported
            button.setAccessibilityIdentifier("runtime-health-apply-candidate")
            button.setAccessibilityHelp(candidate.path)
            return ToolUI.row(ToolUI.column([title, detail], spacing: 1), NSView(), button)
        }, spacing: 3)
        if candidates.isEmpty {
            results.addArrangedSubview(ToolUI.label(L10n.text("未找到候选程序"), secondary: true))
        }
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        let document = NSView()
        scroll.documentView = document
        ToolUI.pin(results, in: document, inset: 4)
        document.translatesAutoresizingMaskIntoConstraints = false
        document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor).isActive = true
        scroll.heightAnchor.constraint(equalToConstant: min(128, CGFloat(max(1, candidates.count) * 39 + 8))).isActive = true
        addArrangedSubview(ToolUI.row(ToolUI.heading(L10n.text("检测到的程序")), NSView(),
            SettingsControls.button(L10n.text("取消"), action: dismiss)))
        addArrangedSubview(scroll)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}
