import AppKit
import VeluneBindings

@MainActor final class ScheduleEditor: NSViewController {
    private let store: DeviceStore
    private let changed: (String, String, Bool) -> Void
    private var raw: String
    private var zone: String
    private var mode = Mode.loading
    private var hour = 9
    private var minute = 0
    private var interval = 1
    private var weekdays: Set<Int> = [1]
    private let input = NSView()
    private let preview = ToolUI.label(secondary: true, lines: 0)
    private let dates = ToolUI.label(secondary: true, lines: 0)
    private lazy var times = DisclosureSectionView(title: L10n.text("执行预览"), content: dates)
    private var request: Task<Void, Never>?

    private enum Mode: Int, CaseIterable { case daily, weekly, hourly, custom, loading }
    private var effectivePattern: SchedulePattern? {
        switch mode {
        case .daily: .daily(hour: UInt8(hour), minute: UInt8(minute))
        case .weekly: .weekly(weekdays: Data(weekdays.sorted().map(UInt8.init)), hour: UInt8(hour), minute: UInt8(minute))
        case .hourly: .hourly(interval: UInt16(interval))
        case .custom: .custom
        case .loading: nil
        }
    }

    init(task: ScheduledTask, store: DeviceStore, changed: @escaping (String, String, Bool) -> Void) {
        raw = task.rrule
        zone = task.timeZone
        self.store = store
        self.changed = changed
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { request?.cancel() }

    override func loadView() {
        times.isHidden = true
        times.identify("schedule-preview")
        let stack = ToolUI.column([input, preview, times], spacing: 6)
        ToolUI.width(times, in: stack)
        view = stack
        ToolUI.width(input, in: stack)
        ToolUI.width(preview, in: stack)
        renderInputs()
        validate()
    }

    private static var calendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        return calendar
    }

    private func renderInputs() {
        let schedule = ToolPicker([L10n.text("每天"), L10n.text("每周"), L10n.text("按小时间隔"), L10n.text("自定义规则")], selected: mode == .loading ? -1 : mode.rawValue) { [weak self] index in
            guard let self, let next = Mode(rawValue: index) else { return }
            mode = next
            renderInputs()
            validate()
        }
        schedule.isEnabled = mode != .loading
        schedule.setAccessibilityLabel(L10n.text("重复"))
        let zoneField = ScheduledZoneInput(zone) { [weak self] value in
            self?.zone = value
            self?.validate()
        }
        var fields: [(String, NSView)] = [(L10n.text("重复"), schedule), (L10n.text("时区"), zoneField)]
        if mode == .daily || mode == .weekly {
            let time = ScheduleTimePicker(hour: hour, minute: minute) { [weak self] date in
                let components = Self.calendar.dateComponents([.hour, .minute], from: date)
                self?.hour = components.hour ?? 0
                self?.minute = components.minute ?? 0
                self?.validate()
            }
            fields.append((L10n.text("时间"), time))
        }
        if mode == .weekly {
            let days = (1...7).map { day in
                ToolToggle(weekdayName(day), checked: weekdays.contains(day)) { [weak self] checked in
                    if checked { self?.weekdays.insert(day) }
                    else { self?.weekdays.remove(day) }
                    self?.validate()
                }
            }
            fields.append((L10n.text("星期"), NSStackView(views: days)))
        }
        if mode == .hourly {
            let value = ToolField(String(interval), placeholder: "1–168") { [weak self] text in
                guard let self else { return }
                guard let parsed = Int(text), (1...168).contains(parsed) else {
                    request?.cancel()
                    changed(raw, zone, false)
                    showMessage(L10n.text("请输入 1 至 168 小时。"))
                    return
                }
                interval = parsed
                validate()
            }
            fields.append((L10n.text("整点间隔（小时）"), value))
        }
        if mode == .custom {
            let field = ToolUI.text(raw, editable: true, monospaced: true) { [weak self] text in
                self?.raw = text
                self?.validate()
            }
            field.setAccessibilityLabel(L10n.text("自定义 RFC 5545 规则"))
            let scroll = field.scrollHost()
            scroll.heightAnchor.constraint(equalToConstant: 86).isActive = true
            fields.append((L10n.text("RFC 5545 规则"), scroll))
        }
        input.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(ToolUI.form(fields), in: input)
    }

    private func showMessage(_ message: String) {
        times.isHidden = true
        preview.isHidden = false
        preview.stringValue = message
    }

    private func validate() {
        request?.cancel()
        changed(raw, zone, false)
        showMessage(L10n.text("正在计算触发时间…"))
        let raw = raw, zone = zone, pattern = effectivePattern
        request = Task { [weak self, store] in
            do { try await Task.sleep(for: .milliseconds(150)) } catch { return }
            let result = await readSchedulePreview(store: store, rule: raw, zone: zone, pattern: pattern)
            guard let self, !Task.isCancelled else { return }
            switch result {
            case .success(let value):
                self.raw = value.rrule
                if mode == .loading {
                    switch value.pattern {
                    case .daily(let h, let m): mode = .daily; hour = Int(h); minute = Int(m)
                    case .weekly(let days, let h, let m): mode = .weekly; weekdays = Set(days.map(Int.init)); hour = Int(h); minute = Int(m)
                    case .hourly(let value): mode = .hourly; interval = Int(value)
                    case .custom: mode = .custom
                    }
                    renderInputs()
                }
                let upcoming = value.nextAtUnixMs.map { scheduleDate($0, zone: value.timeZone) }
                if let first = upcoming.first {
                    dates.stringValue = upcoming.joined(separator: "\n")
                    times.summary = first
                    preview.isHidden = true
                    times.isHidden = false
                } else {
                    showMessage(L10n.text("此规则已无未来触发，不能启用。"))
                }
                changed(value.rrule, zone, true)
            case .failure(let error):
                if mode == .loading { mode = .custom; renderInputs() }
                showMessage(AppProblem.failure(error, source: L10n.text("定时任务")).localizedDetail)
            }
        }
    }
}

@MainActor func readSchedulePreview(store: DeviceStore, rule: String, zone: String, pattern: SchedulePattern? = nil) async -> Result<SchedulePreview, Error> {
    guard let transport = store.transport else { return .failure(SchedulePreviewError.unavailable) }
    return await withCheckedContinuation { continuation in
        store.performOnQueue {
            continuation.resume(returning: Result {
                guard let preview = try transport.scheduledTasks(.previewSchedule(rrule: rule, timeZone: zone, pattern: pattern)).schedulePreview else {
                    throw SchedulePreviewError.missing
                }
                return preview
            })
        }
    }
}

private enum SchedulePreviewError: LocalizedError {
    case unavailable, missing
    var errorDescription: String? { self == .unavailable ? L10n.text("暂时无法连接执行设备。") : L10n.text("核心未返回日程预览。") }
}

// AppKit can create a popup window while configuring NSComboBox, even before its host is shown.
@MainActor final class ScheduledZoneInput: NSView {
    private let makeField: () -> ScheduledZoneField

    init(_ value: String, changed: @escaping (String) -> Void) {
        makeField = { ScheduledZoneField(value, changed: changed) }
        super.init(frame: .zero)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        NotificationCenter.default.removeObserver(self, name: NSWindow.didChangeOcclusionStateNotification, object: nil)
        guard let window, subviews.isEmpty else { return }
        if window.isVisible {
            installField()
        } else {
            NotificationCenter.default.addObserver(self, selector: #selector(installField),
                                                   name: NSWindow.didChangeOcclusionStateNotification, object: window)
        }
    }

    @objc private func installField() {
        guard let window, window.isVisible, subviews.isEmpty else { return }
        NotificationCenter.default.removeObserver(self, name: NSWindow.didChangeOcclusionStateNotification, object: window)
        ToolUI.pin(makeField(), in: self)
    }
}

@MainActor final class ScheduledZoneField: NSComboBox, NSComboBoxDelegate, NSComboBoxDataSource {
    private static let zones = ["UTC"] + TimeZone.knownTimeZoneIdentifiers.filter { $0 != "UTC" }
    private let changed: (String) -> Void
    private var matches = ScheduledZoneField.zones
    private var dropdownOpen = false

    init(_ value: String, changed: @escaping (String) -> Void) {
        self.changed = changed
        super.init(frame: .zero)
        usesDataSource = true
        dataSource = self
        stringValue = value
        placeholderString = L10n.text("搜索城市或 IANA 时区")
        setAccessibilityLabel(L10n.text("IANA 时区"))
        delegate = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    func numberOfItems(in comboBox: NSComboBox) -> Int { matches.count }

    func comboBox(_ comboBox: NSComboBox, objectValueForItemAt index: Int) -> Any? {
        matches.indices.contains(index) ? matches[index] : nil
    }

    func controlTextDidChange(_ notification: Notification) {
        reloadMatches()
        changed(stringValue)
    }

    func comboBoxWillPopUp(_ notification: Notification) {
        reloadMatches()
        dropdownOpen = true
    }

    func comboBoxWillDismiss(_ notification: Notification) { dropdownOpen = false }

    func comboBoxSelectionDidChange(_ notification: Notification) {
        let index = indexOfSelectedItem
        if matches.indices.contains(index) { changed(matches[index]) }
    }

    static func matchingZones(_ value: String) -> [String] {
        let query = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return query.isEmpty || zones.contains(query) ? zones
            : zones.filter { $0.localizedCaseInsensitiveContains(query) }
    }

    private func reloadMatches() {
        let filtered = Self.matchingZones(stringValue)
        guard filtered != matches else { return }
        matches = filtered
        if dropdownOpen { reloadData() }
    }
}

@MainActor private final class ScheduleTimePicker: NSDatePicker {
    private let changed: (Date) -> Void

    init(hour: Int, minute: Int, changed: @escaping (Date) -> Void) {
        self.changed = changed
        super.init(frame: .zero)
        datePickerStyle = .textFieldAndStepper
        datePickerElements = .hourMinute
        locale = Locale(identifier: "en_GB")
        timeZone = TimeZone(secondsFromGMT: 0)
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone!
        dateValue = calendar.date(from: DateComponents(year: 2001, month: 1, day: 1, hour: hour, minute: minute))!
        target = self
        action = #selector(update)
        setAccessibilityLabel(L10n.text("时间"))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    @objc private func update() { changed(dateValue) }
}
