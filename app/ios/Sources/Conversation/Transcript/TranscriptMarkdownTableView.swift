import UIKit

/// Every cell is native selectable text. Columns share the transcript width and
/// wrap long text; a table scrolls sideways only when its columns cannot shrink
/// any further.
final class TranscriptMarkdownTableBlockView: UIView, UIContextMenuInteractionDelegate {
    private struct Row {
        let view: UIView
        let wrappers: [UIView]
        let textViews: [TranscriptSelectableTextView]
        let widthConstraints: [NSLayoutConstraint]
        let height: NSLayoutConstraint
    }

    private static let cellInset = UIEdgeInsets(top: 8, left: 12, bottom: 8, right: 12)
    private static let minimumColumnWidth: CGFloat = 42
    /// A column with long text stops shrinking here, so it stays readable.
    private static let narrowestWrappedColumn: CGFloat = 140

    private let scroll = UIScrollView()
    private let container = UIStackView()
    private let tableWidth: NSLayoutConstraint
    private var rows: [Row] = []
    private var columnCount = 0
    private var markdown = ""
    private var naturalWidths: [CGFloat] = []
    var textViews: [TranscriptSelectableTextView] { rows.flatMap(\.textViews) }

    override init(frame: CGRect) {
        tableWidth = container.widthAnchor.constraint(equalToConstant: 10)
        super.init(frame: frame)
        scroll.showsHorizontalScrollIndicator = true
        scroll.showsVerticalScrollIndicator = false
        scroll.alwaysBounceHorizontal = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        container.axis = .vertical
        container.layer.borderColor = UIColor.separator.cgColor
        container.layer.borderWidth = 0.5
        container.layer.cornerRadius = 8
        container.clipsToBounds = true
        container.translatesAutoresizingMaskIntoConstraints = false
        addSubview(scroll)
        scroll.addSubview(container)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            container.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            container.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            container.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            container.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            scroll.heightAnchor.constraint(equalTo: container.heightAnchor),
            tableWidth,
        ])
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: TranscriptMarkdownTableBlockView, _) in
            view.container.layer.borderColor = UIColor.separator.cgColor
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(table: TranscriptMarkdownTable, cells: [[NSAttributedString]]) {
        markdown = table.markdown
        let columns = max(1, table.rows.map(\.cells.count).max() ?? 1)
        if columns != columnCount {
            removeRows()
            columnCount = columns
        }
        naturalWidths = measureColumns(cells, columns: columns)
        while rows.count < cells.count { appendRow(columns: columns) }
        while rows.count > cells.count {
            rows.removeLast().view.removeFromSuperview()
        }
        for (index, rowCells) in cells.enumerated() {
            configureRow(rows[index], cells: rowCells, header: table.rows.indices.contains(index) && table.rows[index].header)
        }
        invalidateIntrinsicContentSize()
        setNeedsLayout()
    }

    override func layoutSubviews() {
        applyLayout(forWidth: bounds.width)
        super.layoutSubviews()
    }

    private func applyLayout(forWidth width: CGFloat) {
        guard width > 0 else { return }
        let widths = columnWidths(fitting: width)
        tableWidth.constant = widths.reduce(0, +)
        for row in rows {
            for (column, constraint) in row.widthConstraints.enumerated() { constraint.constant = widths[column] }
            row.height.constant = rowHeight(row, widths: widths)
        }
    }

    /// Short columns keep their natural width; the long ones split what is left.
    private func columnWidths(fitting available: CGFloat) -> [CGFloat] {
        var widths = naturalWidths
        guard widths.reduce(0, +) > available else { return widths }
        var remaining = available
        let ascending = widths.indices.sorted { widths[$0] < widths[$1] }
        for (position, column) in ascending.enumerated() {
            let share = floor(remaining / CGFloat(ascending.count - position))
            widths[column] = min(widths[column], max(share, Self.narrowestWrappedColumn))
            remaining = max(0, remaining - widths[column])
        }
        return widths
    }

    private func rowHeight(_ row: Row, widths: [CGFloat]) -> CGFloat {
        let inset = Self.cellInset
        let text = zip(row.textViews, widths).map { text, width in
            text.sizeThatFits(CGSize(width: max(1, width - inset.left - inset.right), height: .greatestFiniteMagnitude)).height
        }.max() ?? 0
        return ceil(text + inset.top + inset.bottom)
    }

    private func measureColumns(_ rows: [[NSAttributedString]], columns: Int) -> [CGFloat] {
        (0..<columns).map { column in
            let content = rows.reduce(CGFloat(20)) { width, row in
                guard row.indices.contains(column) else { return width }
                let measured = row[column].boundingRect(with: CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude),
                                                        options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
                return max(width, ceil(measured.width) + Self.cellInset.left + Self.cellInset.right + 1)
            }
            return max(Self.minimumColumnWidth, content)
        }
    }

    private func appendRow(columns: Int) {
        let view = UIView()
        let stack = UIStackView()
        stack.axis = .horizontal
        stack.alignment = .fill
        stack.distribution = .fill
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stack.topAnchor.constraint(equalTo: view.topAnchor),
            stack.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        let height = view.heightAnchor.constraint(equalToConstant: 0)
        height.isActive = true
        var wrappers: [UIView] = []
        var texts: [TranscriptSelectableTextView] = []
        var constraints: [NSLayoutConstraint] = []
        for column in 0..<columns {
            let wrapper = UIView()
            // The copy-table recognizer is a sibling below the selectable
            // text, not an ancestor recognizer competing with text selection.
            let menuZone = UIView()
            menuZone.translatesAutoresizingMaskIntoConstraints = false
            wrapper.addSubview(menuZone)
            menuZone.addInteraction(UIContextMenuInteraction(delegate: self))
            let text = TranscriptSelectableTextView()
            text.translatesAutoresizingMaskIntoConstraints = false
            wrapper.addSubview(text)
            if column > 0 { addSeparator(to: wrapper, vertical: true) }
            let width = wrapper.widthAnchor.constraint(equalToConstant: Self.minimumColumnWidth)
            let inset = Self.cellInset
            NSLayoutConstraint.activate([
                width,
                menuZone.leadingAnchor.constraint(equalTo: wrapper.leadingAnchor),
                menuZone.trailingAnchor.constraint(equalTo: wrapper.trailingAnchor),
                menuZone.topAnchor.constraint(equalTo: wrapper.topAnchor),
                menuZone.bottomAnchor.constraint(equalTo: wrapper.bottomAnchor),
                text.leadingAnchor.constraint(equalTo: wrapper.leadingAnchor, constant: inset.left),
                text.trailingAnchor.constraint(equalTo: wrapper.trailingAnchor, constant: -inset.right),
                text.topAnchor.constraint(equalTo: wrapper.topAnchor, constant: inset.top),
                text.bottomAnchor.constraint(equalTo: wrapper.bottomAnchor, constant: -inset.bottom),
            ])
            wrappers.append(wrapper)
            texts.append(text)
            constraints.append(width)
            stack.addArrangedSubview(wrapper)
        }
        if !rows.isEmpty { addSeparator(to: view, vertical: false) }
        rows.append(Row(view: view, wrappers: wrappers, textViews: texts, widthConstraints: constraints, height: height))
        container.addArrangedSubview(view)
    }

    /// Grid lines are drawn on their own. A separator-colored backdrop showing
    /// through translucent fills turned the whole table dark grey.
    private func addSeparator(to view: UIView, vertical: Bool) {
        let line = UIView()
        line.backgroundColor = .separator
        line.isUserInteractionEnabled = false
        line.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(line)
        NSLayoutConstraint.activate([
            line.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            line.topAnchor.constraint(equalTo: view.topAnchor),
            vertical ? line.bottomAnchor.constraint(equalTo: view.bottomAnchor) : line.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            (vertical ? line.widthAnchor : line.heightAnchor).constraint(equalToConstant: 0.5),
        ])
    }

    private func configureRow(_ row: Row, cells: [NSAttributedString], header: Bool) {
        for column in 0..<columnCount {
            let wrapper = row.wrappers[column]
            wrapper.backgroundColor = header ? .quaternarySystemFill : .clear
            guard cells.indices.contains(column) else {
                row.textViews[column].setAttributedTextPreservingSelection(NSAttributedString())
                continue
            }
            row.textViews[column].setAttributedTextPreservingSelection(cells[column])
        }
    }

    private func removeRows() {
        for row in rows { row.view.removeFromSuperview() }
        rows = []
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let widths = columnWidths(fitting: size.width)
        let height = rows.reduce(CGFloat(0)) { $0 + rowHeight($1, widths: widths) }
        return CGSize(width: min(size.width, widths.reduce(0, +)), height: height)
    }

    func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                configurationForMenuAtLocation location: CGPoint) -> UIContextMenuConfiguration? {
        // Cell text owns long-press selection. The copy-table menu is only for
        // the padding/grid area outside a selectable cell's text control.
        for text in textViews {
            let frame = text.convert(text.bounds, to: interaction.view)
            if frame.contains(location) { return nil }
        }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in
            UIMenu(children: [UIAction(title: L10n.text("复制表格"), image: UIImage(systemName: "doc.on.doc")) { _ in
                UIPasteboard.general.string = self.markdown
            }])
        }
    }

    func contextMenuInteraction(_ interaction: UIContextMenuInteraction,
                                previewForHighlightingMenuWithConfiguration configuration: UIContextMenuConfiguration) -> UITargetedPreview? {
        let parameters = UIPreviewParameters()
        // The grid is usually narrower than the row it sits in.
        let grid = container.convert(container.bounds, to: self).intersection(bounds)
        parameters.visiblePath = UIBezierPath(roundedRect: grid, cornerRadius: 8)
        return UITargetedPreview(view: self, parameters: parameters)
    }
}
