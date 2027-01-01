import AppKit
import VeluneBindings

@MainActor final class ChangeReviewDiffView: NSView {
    private let stack = NSStackView()
    private let scroll = NSTextView.scrollableTextView()
    private let prompt = NSTextField(labelWithString: L10n.text("选择文件查看差异"))
    private let spinner = NSProgressIndicator()
    private let loading = NSView()
    private var failure: ReadFailureView?
    private var displayedDiff: FileDiff?

    init() {
        super.init(frame: .zero)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 0
        fill(with: stack)
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        if let text = scroll.documentView as? NSTextView {
            text.isEditable = false
            text.isRichText = true
            text.textContainerInset = NSSize(width: 8, height: 8)
            text.setAccessibilityLabel(L10n.text("文件差异"))
        }
        prompt.alignment = .center
        prompt.textColor = .secondaryLabelColor
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isDisplayedWhenStopped = false
        spinner.setAccessibilityLabel(L10n.text("正在读取文件差异"))
        loading.addSubview(spinner)
        spinner.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            spinner.centerXAnchor.constraint(equalTo: loading.centerXAnchor),
            spinner.centerYAnchor.constraint(equalTo: loading.centerYAnchor),
            loading.heightAnchor.constraint(equalToConstant: 24)
        ])
        for item in [prompt, loading, scroll] {
            stack.addArrangedSubview(item)
            item.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
        showSelectionPrompt()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func showSelectionPrompt() {
        show(nil)
        prompt.isHidden = false
    }

    func begin(path: String) {
        clearFailure()
        if displayedDiff?.path != path { show(nil) }
        prompt.isHidden = true
        loading.isHidden = false
        spinner.startAnimation(nil)
    }

    func show(_ diff: FileDiff?) {
        clearFailure()
        spinner.stopAnimation(nil)
        loading.isHidden = true
        prompt.isHidden = true
        scroll.isHidden = diff == nil
        guard displayedDiff != diff else { return }
        let samePath = displayedDiff?.path == diff?.path
        displayedDiff = diff
        guard let text = scroll.documentView as? NSTextView else { return }
        text.textStorage?.setAttributedString(diff.map(render) ?? NSAttributedString(string: ""))
        if !samePath { text.scrollRangeToVisible(NSRange(location: 0, length: 0)) }
    }

    func fail(_ detail: String, retry: @escaping () -> Void) {
        clearFailure()
        spinner.stopAnimation(nil)
        loading.isHidden = true
        let notice = ReadFailureView(title: L10n.text("无法读取文件差异"), detail: detail, retry: retry)
        stack.insertArrangedSubview(notice, at: 0)
        notice.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        failure = notice
    }

    private func clearFailure() {
        failure?.removeFromSuperview()
        failure = nil
    }

    private func render(_ diff: FileDiff) -> NSAttributedString {
        let content = NSMutableAttributedString()
        let appearance = AppearancePreferences.shared.values
        let mono = NSFont.monospacedSystemFont(ofSize: 11 * appearance.codeScale, weight: .regular)
        let caption = appearance.uiFont(size: 11)
        for line in diff.lines {
            let (marker, tint, foreground): (String, NSColor, NSColor) = switch line.kind {
            case .added: ("+ ", .systemGreen.withAlphaComponent(0.14), .labelColor)
            case .removed: ("− ", .systemRed.withAlphaComponent(0.14), .labelColor)
            case .hunk: ("  ", .quaternaryLabelColor, .secondaryLabelColor)
            case .context: ("  ", .clear, .labelColor)
            case .notice: ("  ", .clear, .secondaryLabelColor)
            }
            content.append(NSAttributedString(string: marker + line.text + "\n",
                attributes: [.font: mono, .foregroundColor: foreground, .backgroundColor: tint]))
        }
        if diff.truncated || diff.lines.isEmpty {
            let note = diff.truncated ? L10n.text("差异过长，只显示开头部分。") : L10n.text("没有可显示的文本差异。")
            content.append(NSAttributedString(string: note,
                attributes: [.font: caption, .foregroundColor: NSColor.secondaryLabelColor]))
        }
        return content
    }
}

@MainActor final class ChangedFileCell: NSView {
    init(file: ChangedFile) {
        super.init(frame: .zero)
        let appearance = AppearancePreferences.shared.values
        let (letter, status, tint, from): (String, String, NSColor, String?) = switch file.kind {
        case .added: ("A", L10n.text("新增"), .systemGreen, nil)
        case .modified: ("M", L10n.text("修改"), .systemOrange, nil)
        case .deleted: ("D", L10n.text("删除"), .systemRed, nil)
        case .renamed(let from): ("R", L10n.text("重命名"), .systemBlue, from)
        case .untracked: ("?", L10n.text("未跟踪"), .secondaryLabelColor, nil)
        case .conflicted: ("U", L10n.text("冲突"), .systemRed, nil)
        }
        let marker = NSTextField(labelWithString: letter)
        marker.font = appearance.uiFont(size: 11, weight: .semibold, monospaced: true)
        marker.textColor = tint
        marker.toolTip = status
        marker.setAccessibilityLabel(status)
        marker.widthAnchor.constraint(equalToConstant: 14).isActive = true

        let filePath = file.path as NSString
        let name = NSTextField(labelWithString: filePath.lastPathComponent)
        name.font = appearance.uiFont(size: 12)
        name.lineBreakMode = .byTruncatingMiddle
        name.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        name.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let row = NSStackView(views: [marker, name])
        row.alignment = .firstBaseline
        row.distribution = .fill
        row.spacing = 6
        if let additions = file.additions, let deletions = file.deletions {
            for (string, color) in [("+\(additions)", NSColor.systemGreen), ("−\(deletions)", NSColor.systemRed)] {
                let count = NSTextField(labelWithString: string)
                count.font = appearance.uiFont(size: 10, digits: true)
                count.textColor = color
                count.setContentHuggingPriority(.required, for: .horizontal)
                count.setContentCompressionResistancePriority(.required, for: .horizontal)
                row.addArrangedSubview(count)
            }
        }
        let folder = from.map { "← " + $0 } ?? filePath.deletingLastPathComponent
        let content = ToolUI.column([row], spacing: 1)
        ToolUI.width(row, in: content)
        if !folder.isEmpty {
            let label = NSTextField(labelWithString: folder)
            label.font = appearance.uiFont(size: 10)
            label.lineBreakMode = .byTruncatingHead
            label.textColor = .secondaryLabelColor
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            let path = ToolUI.row(label)
            path.edgeInsets = NSEdgeInsets(top: 0, left: 14 + row.spacing, bottom: 0, right: 0)
            content.addArrangedSubview(path)
            ToolUI.width(path, in: content)
        }
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        NSLayoutConstraint.activate([
            content.centerYAnchor.constraint(equalTo: centerYAnchor),
            content.leadingAnchor.constraint(equalTo: leadingAnchor),
            content.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        toolTip = file.path
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}
