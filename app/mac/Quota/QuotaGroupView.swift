import AppKit
import VeluneBindings

extension QuotaTone {
    /// Text and fill colour that carry risk; neutral tones use the platform defaults.
    var color: NSColor? {
        switch self {
        case .normal, .muted: nil
        case .near: .systemOrange
        case .limit: .systemRed
        }
    }
}

/// Native date and time for the moments the core attaches to quota sentences.
enum QuotaTimeFormat {
    static func text(_ value: QuotaTimedText, now: Date = Date(), timeZone: TimeZone = .current) -> String {
        guard let milliseconds = value.atMs else { return L10n.text(value.text) }
        let date = Date(timeIntervalSince1970: Double(milliseconds) / 1000)
        let formatted: String
        switch value.style {
        case .dateTime:
            var calendar = Calendar.current
            calendar.timeZone = timeZone
            var format = Date.FormatStyle.dateTime
            if calendar.component(.year, from: date) != calendar.component(.year, from: now) { format = format.year() }
            format = format.month(.twoDigits).day(.twoDigits).hour(.twoDigits(amPM: .omitted)).minute(.twoDigits)
            format.timeZone = timeZone
            formatted = date.formatted(format)
        case .relative:
            formatted = date.formatted(.relative(presentation: .named))
        }
        return L10n.text(LocalizedText(template: value.text.template, args: [formatted]))
    }
}

/// One account's windows on a shared grid: period, track and reading each have a column of their own,
/// and only the group decides whether it is wide enough for three columns. A reading's text never
/// takes width from a track.
@MainActor final class QuotaGroupView: NSView {
    /// Column and gap sizes are fractions of the body font size.
    enum Metrics {
        static let periodColumn: CGFloat = 10
        static let minimumTrack: CGFloat = 8
        static let gap: CGFloat = 0.75
        /// Three columns plus their two gaps need this much beyond the reading column.
        static let wideThreshold = periodColumn + minimumTrack + 2 * gap
    }

    private let fontSize: CGFloat
    private let header = NSTextField(labelWithString: "")
    private let stack = NSStackView()
    private var rows: [QuotaWindowRowView] = []
    private var valueWidth: CGFloat = 0
    private(set) var isCompact = false

    init(fontSize: CGFloat = NSFont.systemFontSize) {
        self.fontSize = fontSize
        super.init(frame: .zero)
        translatesAutoresizingMaskIntoConstraints = false
        header.font = AppearancePreferences.shared.values.uiFont(size: max(fontSize - 1, 10), weight: .regular, digits: false)
        header.textColor = .secondaryLabelColor
        header.alignment = .right
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor)
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    /// Rows are reused while the same windows stay in the same order, so a refresh never moves the tracks.
    func update(_ group: QuotaGroupDisplay) {
        let font = AppearancePreferences.shared.values.uiFont(size: fontSize, weight: .regular, digits: true)
        valueWidth = ceil(NSAttributedString(string: L10n.text(group.widestValue), attributes: [.font: font]).size().width) + 2
        header.stringValue = L10n.text(group.directionLabel)
        if rows.map(\.windowID) != group.windows.map(\.id) {
            for row in rows { row.removeFromSuperview() }
            stack.arrangedSubviews.forEach { stack.removeArrangedSubview($0); $0.removeFromSuperview() }
            rows = group.windows.map { QuotaWindowRowView(windowID: $0.id, fontSize: fontSize) }
            if !rows.isEmpty {
                stack.addArrangedSubview(header)
                header.trailingAnchor.constraint(equalTo: stack.trailingAnchor).isActive = true
                stack.setCustomSpacing(2, after: header)
            }
            for row in rows {
                stack.addArrangedSubview(row)
                row.leadingAnchor.constraint(equalTo: stack.leadingAnchor).isActive = true
                row.trailingAnchor.constraint(equalTo: stack.trailingAnchor).isActive = true
                row.setCompact(isCompact)
            }
        }
        for (row, window) in zip(rows, group.windows) {
            row.update(window, valueWidth: valueWidth)
        }
        needsLayout = true
    }

    private var compactThreshold: CGFloat { Metrics.wideThreshold * fontSize + valueWidth }

    override func layout() {
        let compact = bounds.width > 0 && bounds.width < compactThreshold
        if compact != isCompact {
            isCompact = compact
            for row in rows { row.setCompact(compact) }
        }
        super.layout()
    }
}

@MainActor final class QuotaWindowRowView: NSView {
    let windowID: String
    let gauge: QuotaGauge
    private let fontSize: CGFloat
    private let period: NSTextField
    private let models: NSTextField
    private let titleStack: NSStackView
    private let value = NSTextField(labelWithString: "")
    private let time: NSTextField
    private let detail: NSTextField
    private let valueWidth: NSLayoutConstraint
    private var wide: [NSLayoutConstraint] = []
    private var compact: [NSLayoutConstraint] = []
    private var timeConstraints: [NSLayoutConstraint] = []
    private var detailFirstConstraints: [NSLayoutConstraint] = []
    private var detailAfterTime: [NSLayoutConstraint] = []
    private var gaugeBottom: NSLayoutConstraint!
    private var timeBottom: NSLayoutConstraint!
    private var detailBottom: NSLayoutConstraint!

    init(windowID: String, fontSize: CGFloat) {
        self.windowID = windowID
        self.fontSize = fontSize
        let fonts = AppearancePreferences.shared.values
        period = ToolUI.label(lines: 0)
        period.font = fonts.uiFont(size: fontSize, weight: .regular, digits: false)
        models = ToolUI.label(secondary: true, lines: 0)
        models.font = fonts.uiFont(size: max(fontSize - 1, 10), weight: .regular, digits: false)
        time = ToolUI.label(secondary: true, lines: 0)
        time.font = fonts.uiFont(size: max(fontSize - 1, 10), weight: .regular, digits: true)
        detail = ToolUI.label(secondary: true, lines: 0)
        detail.font = fonts.uiFont(size: max(fontSize - 1, 10), weight: .regular, digits: true)
        gauge = QuotaGauge(percent: 0, tone: .muted, label: "")
        titleStack = NSStackView(views: [period, models])
        valueWidth = value.widthAnchor.constraint(equalToConstant: 0)
        super.init(frame: .zero)
        translatesAutoresizingMaskIntoConstraints = false
        titleStack.orientation = .vertical
        titleStack.alignment = .leading
        titleStack.spacing = 1
        value.font = fonts.uiFont(size: fontSize, weight: .regular, digits: true)
        value.alignment = .right
        value.lineBreakMode = .byClipping
        value.setContentCompressionResistancePriority(.required, for: .horizontal)
        for child in [titleStack, gauge, value, time, detail] as [NSView] {
            child.translatesAutoresizingMaskIntoConstraints = false
            addSubview(child)
        }
        let em = fontSize
        let gap = QuotaGroupView.Metrics.gap * em
        func priority(_ constraint: NSLayoutConstraint, _ value: NSLayoutConstraint.Priority) -> NSLayoutConstraint {
            constraint.priority = value
            return constraint
        }
        NSLayoutConstraint.activate([
            titleStack.leadingAnchor.constraint(equalTo: leadingAnchor),
            titleStack.topAnchor.constraint(equalTo: topAnchor),
            value.trailingAnchor.constraint(equalTo: trailingAnchor),
            value.topAnchor.constraint(equalTo: topAnchor),
            valueWidth,
            time.leadingAnchor.constraint(equalTo: leadingAnchor),
            time.trailingAnchor.constraint(equalTo: trailingAnchor),
            detail.leadingAnchor.constraint(equalTo: leadingAnchor),
            detail.trailingAnchor.constraint(equalTo: trailingAnchor),
            bottomAnchor.constraint(greaterThanOrEqualTo: titleStack.bottomAnchor),
            bottomAnchor.constraint(greaterThanOrEqualTo: value.bottomAnchor),
            bottomAnchor.constraint(greaterThanOrEqualTo: gauge.bottomAnchor)
        ])
        gaugeBottom = priority(bottomAnchor.constraint(equalTo: gauge.bottomAnchor), .defaultHigh)
        gaugeBottom.isActive = true
        wide = [
            titleStack.widthAnchor.constraint(equalToConstant: QuotaGroupView.Metrics.periodColumn * em),
            gauge.leadingAnchor.constraint(equalTo: titleStack.trailingAnchor, constant: gap),
            gauge.trailingAnchor.constraint(equalTo: value.leadingAnchor, constant: -gap),
            gauge.centerYAnchor.constraint(equalTo: value.centerYAnchor)
        ]
        compact = [
            titleStack.trailingAnchor.constraint(lessThanOrEqualTo: value.leadingAnchor, constant: -gap),
            gauge.leadingAnchor.constraint(equalTo: leadingAnchor),
            gauge.trailingAnchor.constraint(equalTo: trailingAnchor),
            gauge.topAnchor.constraint(greaterThanOrEqualTo: titleStack.bottomAnchor, constant: 6),
            gauge.topAnchor.constraint(greaterThanOrEqualTo: value.bottomAnchor, constant: 6),
            priority(gauge.topAnchor.constraint(equalTo: titleStack.bottomAnchor, constant: 6), .defaultHigh)
        ]
        timeConstraints = [
            time.topAnchor.constraint(greaterThanOrEqualTo: titleStack.bottomAnchor, constant: 3),
            time.topAnchor.constraint(greaterThanOrEqualTo: value.bottomAnchor, constant: 3),
            time.topAnchor.constraint(greaterThanOrEqualTo: gauge.bottomAnchor, constant: 3),
            priority(time.topAnchor.constraint(equalTo: gauge.bottomAnchor, constant: 3), .defaultHigh)
        ]
        detailFirstConstraints = [
            detail.topAnchor.constraint(greaterThanOrEqualTo: titleStack.bottomAnchor, constant: 3),
            detail.topAnchor.constraint(greaterThanOrEqualTo: value.bottomAnchor, constant: 3),
            detail.topAnchor.constraint(greaterThanOrEqualTo: gauge.bottomAnchor, constant: 3),
            priority(detail.topAnchor.constraint(equalTo: gauge.bottomAnchor, constant: 3), .defaultHigh)
        ]
        detailAfterTime = [detail.topAnchor.constraint(equalTo: time.bottomAnchor, constant: 2)]
        timeBottom = time.bottomAnchor.constraint(equalTo: bottomAnchor)
        detailBottom = detail.bottomAnchor.constraint(equalTo: bottomAnchor)
        time.isHidden = true
        detail.isHidden = true
        NSLayoutConstraint.activate(wide)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func setCompact(_ isCompact: Bool) {
        NSLayoutConstraint.deactivate(isCompact ? wide : compact)
        NSLayoutConstraint.activate(isCompact ? compact : wide)
    }

    private func setDetailRows(time hasTime: Bool, detail hasDetail: Bool) {
        var verticalConstraints = timeConstraints + detailFirstConstraints + detailAfterTime
        verticalConstraints.append(contentsOf: [gaugeBottom, timeBottom, detailBottom])
        NSLayoutConstraint.deactivate(verticalConstraints)
        time.isHidden = !hasTime
        detail.isHidden = !hasDetail
        if hasTime { NSLayoutConstraint.activate(timeConstraints) }
        if hasDetail {
            NSLayoutConstraint.activate(hasTime ? detailAfterTime : detailFirstConstraints)
            detailBottom.isActive = true
        } else if hasTime {
            timeBottom.isActive = true
        } else {
            gaugeBottom.isActive = true
        }
    }

    func update(_ window: QuotaWindowDisplay, valueWidth width: CGFloat) {
        valueWidth.constant = width
        let periodText = L10n.text(window.period)
        period.stringValue = periodText
        models.stringValue = window.models.map { L10n.text($0) } ?? ""
        models.isHidden = window.models == nil
        let reading = L10n.text(window.compactValue)
        value.stringValue = reading
        value.textColor = window.readingTone.color ?? (window.readingTone == .muted ? .secondaryLabelColor : .labelColor)
        let spokenReading = L10n.text(window.value)
        let timeText = window.timeProgress.map { L10n.text($0.text) }
        time.stringValue = timeText ?? ""
        gauge.update(percent: Double(window.reading), tone: window.readingTone,
                     label: L10n.text("{0}，{1}", periodText, spokenReading),
                     timeMarker: window.timeProgress?.marker)
        let reset = window.reset.map { QuotaTimeFormat.text($0) }
        let status = window.status.map { L10n.text($0) }
        let separator = L10n.text("，")
        let dated = window.notes.firstIndex { $0.atMs != nil } ?? window.notes.endIndex
        let limits = window.notes[..<dated].map { QuotaTimeFormat.text($0) }
        let times = window.notes[dated...].map { QuotaTimeFormat.text($0) }
        let warning = [status].compactMap { $0 }
        var lines: [String] = []
        if let reset {
            if window.notes.isEmpty {
                lines.append((warning + [reset]).joined(separator: separator))
            } else {
                lines.append(reset)
                if !limits.isEmpty || status != nil { lines.append((warning + limits).joined(separator: separator)) }
                if !times.isEmpty { lines.append(times.joined(separator: separator)) }
            }
        } else {
            if !limits.isEmpty || status != nil { lines.append((warning + limits).joined(separator: separator)) }
            if !times.isEmpty { lines.append(times.joined(separator: separator)) }
        }
        let text = NSMutableAttributedString(string: lines.joined(separator: "\n"), attributes: [
            .font: detail.font ?? NSFont.systemFont(ofSize: fontSize), .foregroundColor: NSColor.secondaryLabelColor
        ])
        if let status, let color = window.tone.color {
            text.addAttribute(.foregroundColor, value: color, range: (text.string as NSString).range(of: status))
        }
        detail.attributedStringValue = text
        let hidden = window.hiddenDetails.map { QuotaTimeFormat.text($0) }
        let help = hidden.isEmpty ? nil : hidden.joined(separator: "\n")
        for target in [self, titleStack, period, models, value, time, detail, gauge] as [NSView] {
            target.toolTip = help
            target.setAccessibilityHelp(help)
        }
        setDetailRows(time: timeText != nil, detail: !lines.isEmpty)
    }
}

@MainActor final class QuotaGauge: NSView {
    /// The reading in the group's direction, 0 through 100.
    private(set) var percent = 0.0
    private(set) var timeMarker: Double?
    private var tone = QuotaTone.muted

    init(percent: Double, tone: QuotaTone, label: String) {
        super.init(frame: .zero)
        translatesAutoresizingMaskIntoConstraints = false
        widthAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
        setAccessibilityElement(true)
        setAccessibilityRole(.progressIndicator)
        setAccessibilityMinValue(0)
        setAccessibilityMaxValue(100)
        update(percent: percent, tone: tone, label: label)
    }

    func update(percent: Double, tone: QuotaTone, label: String, timeMarker: Double? = nil) {
        self.percent = percent
        self.tone = tone
        self.timeMarker = timeMarker.map { min(max($0, 0), 1) }
        setAccessibilityLabel(label)
        setAccessibilityValue(percent)
        needsDisplay = true
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: 12) }

    override func draw(_ dirtyRect: NSRect) {
        let track = NSRect(x: bounds.minX, y: bounds.midY - 3, width: bounds.width, height: 6)
        let trackPath = NSBezierPath(roundedRect: track, xRadius: 3, yRadius: 3)
        NSColor.labelColor.withAlphaComponent(0.09).setFill()
        trackPath.fill()

        let tint = fillColor
        if percent == 0, tone.color != nil {
            // Preserve the empty fill at zero and carry the risk on the outline.
            tint.setStroke()
            let outline = NSBezierPath(roundedRect: track.insetBy(dx: 0.5, dy: 0.5), xRadius: 2.5, yRadius: 2.5)
            outline.lineWidth = 1
            outline.stroke()
        } else if percent > 0 {
            let width = track.width * CGFloat(percent / 100)
            let x = userInterfaceLayoutDirection == .rightToLeft ? track.maxX - width : track.minX
            let fill = NSRect(x: x, y: track.minY, width: width, height: track.height)
            let radius = min(3, width / 2)
            tint.setFill()
            NSBezierPath(roundedRect: fill, xRadius: radius, yRadius: 3).fill()
        }
        if let timeMarker {
            let fraction = CGFloat(timeMarker)
            let x = userInterfaceLayoutDirection == .rightToLeft
                ? track.maxX - track.width * fraction
                : track.minX + track.width * fraction
            let halo = NSRect(x: x - 2, y: track.midY - 5, width: 4, height: 10)
            NSColor.windowBackgroundColor.withAlphaComponent(0.9).setFill()
            NSBezierPath(roundedRect: halo, xRadius: 2, yRadius: 2).fill()
            let marker = NSRect(x: x - 1, y: track.midY - 5, width: 2, height: 10)
            NSColor.labelColor.setFill()
            NSBezierPath(roundedRect: marker, xRadius: 1, yRadius: 1).fill()
        }
    }

    private var fillColor: NSColor {
        guard tone != .muted else { return .tertiaryLabelColor }
        let tint = tone.color ?? .controlAccentColor
        let dark = effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        let blend = dark ? 0.24 : tone == .near ? 0.41 : 0.20
        return tint.blended(withFraction: blend, of: dark ? .white : .black) ?? tint
    }
}
