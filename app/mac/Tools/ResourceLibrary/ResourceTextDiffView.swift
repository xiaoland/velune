import AppKit

@MainActor final class ResourceTextDiffView: NSScrollView {
    init(native: String?, library: String?) {
        super.init(frame: .zero)
        borderType = .bezelBorder
        hasVerticalScroller = true
        let view = PlainTextView()
        view.isEditable = false
        view.setAccessibilityLabel(L10n.text("原生内容和资源库的差异"))
        documentView = view
        if let storage = view.textStorage {
            let text = NSMutableAttributedString()
            let font = NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
            for line in Self.lines(native: native, library: library) {
                let color: NSColor = line.prefix == "−" ? .systemRed : line.prefix == "+" ? .systemGreen : .labelColor
                text.append(NSAttributedString(string: line.prefix + " " + line.text + "\n", attributes: [
                    .font: font, .foregroundColor: color,
                ]))
            }
            storage.setAttributedString(text)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private static func lines(native: String?, library: String?) -> [(prefix: String, text: String)] {
        let old = native?.components(separatedBy: "\n") ?? []
        let new = library?.components(separatedBy: "\n") ?? []
        var removed = Set<Int>(), inserted = Set<Int>()
        for change in new.difference(from: old) {
            switch change {
            case .remove(let offset, _, _): removed.insert(offset)
            case .insert(let offset, _, _): inserted.insert(offset)
            }
        }
        var result: [(String, String)] = []
        var i = 0, j = 0
        while i < old.count || j < new.count {
            if i < old.count, removed.contains(i) { result.append(("−", old[i])); i += 1 }
            else if j < new.count, inserted.contains(j) { result.append(("+", new[j])); j += 1 }
            else if i < old.count { result.append((" ", old[i])); i += 1; j += 1 }
            else { break }
        }
        return result
    }
}
