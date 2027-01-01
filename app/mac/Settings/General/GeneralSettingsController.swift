import AppKit
import Combine
import VeluneTranscriptRendering

@MainActor final class GeneralSettingsController: SettingsFormController {
    private let store: DeviceStore
    private let openDiagnostics: () -> Void
    private let appearance = AppearancePreferences.shared
    private var appearanceSubscription: AnyCancellable?
    private lazy var diagnostics = SettingsLink(L10n.text("遥测与诊断"), value: L10n.text("正在读取…"), action: openDiagnostics)
    private var diagnosticsTask: Task<Void, Never>?

    init(store: DeviceStore, openDiagnostics: @escaping () -> Void) {
        self.store = store
        self.openDiagnostics = openDiagnostics
        super.init(grouped: true)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        super.loadView()
        let languages = InterfaceLanguage.allCases
        let saved = InterfaceLanguage.saved
        let restart = SettingsControls.label(L10n.text("下次启动 Velune 时生效。"), secondary: true)
        restart.identifier = NSUserInterfaceItemIdentifier("settings.language.restart")
        restart.isHidden = saved.resolved == L10n.language.resolved
        let language = SettingsControls.popup(L10n.text("界面语言"), options: languages.map(\.title),
                                              selected: languages.firstIndex(of: saved)!) { index in
            let choice = languages[index]
            InterfaceLanguage.saved = choice
            restart.isHidden = choice.resolved == L10n.language.resolved
        }
        language.identifier = NSUserInterfaceItemIdentifier("settings.language")
        form.row(L10n.text("界面语言"), language)
        form.add(restart)

        let reset = SettingsControls.button(L10n.text("恢复外观默认值")) { [weak self] in
            self?.appearance.values = AppearanceValues()
        }
        reset.controlSize = .small
        form.section(L10n.text("外观"), trailing: reset)
        let steps = AppearanceValues.zoomSteps
        let zoom = SettingsControls.popup(L10n.text("缩放比例"), options: steps.map { (Double($0) / 100).formatted(.percent) },
                                          selected: steps.firstIndex(of: appearance.values.zoomPercent) ?? 0) { [weak self] index in
            self?.appearance.values.zoomPercent = steps[index]
        }
        form.row(L10n.text("缩放比例"), zoom)
        zoom.identifier = NSUserInterfaceItemIdentifier("settings.appearance.zoom")
        choice(L10n.text("界面字号"), values: AppearanceSize.allCases, key: \.ui, title: { $0.title })
        choice(L10n.text("消息字号"), values: AppearanceSize.allCases, key: \.messages, title: { $0.title })
        choice(L10n.text("代码字号"), values: AppearanceSize.allCases, key: \.code, title: { $0.title })
        choice(L10n.text("紧凑程度"), values: AppearanceDensity.allCases, key: \.density, title: { $0.title })

        let width = SettingsSlider(value: appearance.values.composerWidthRatio, range: 0.5...1) { [weak self] value in
            let ratio = (value * 20).rounded() / 20
            if self?.appearance.values.composerWidthRatio != ratio { self?.appearance.values.composerWidthRatio = ratio }
        }
        width.numberOfTickMarks = 11
        width.allowsTickMarkValuesOnly = true
        width.identifier = NSUserInterfaceItemIdentifier("settings.appearance.composer-width")
        width.setAccessibilityLabel(L10n.text("输入区宽度"))
        let percent = SettingsControls.label("", secondary: true)
        percent.alignment = .right
        percent.font = .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        percent.widthAnchor.constraint(equalToConstant: 48).isActive = true
        let sliderWidth = width.widthAnchor.constraint(equalToConstant: 264)
        sliderWidth.priority = .defaultHigh
        sliderWidth.isActive = true
        form.row(L10n.text("输入区宽度"), ToolUI.row(NSView(), width, percent))

        let caption = ToolUI.heading(L10n.text("会话预览"))
        let message = SettingsControls.label(L10n.text("用一行代码计算任务完成率。"))
        let code = SettingsControls.label("let progress = completed / total", secondary: true)
        let preview = ToolUI.column([caption, message, code])
        typography.add(preview)
        let sizes = form.disclosure(L10n.text("字号与间距"), content: typography)
        sizes.identify("settings.appearance.typography")
        [caption, message, code].forEach { ToolUI.width($0, in: preview) }
        appearanceSubscription = appearance.$values.sink { value in
            if let index = steps.firstIndex(of: value.zoomPercent) { zoom.selectItem(at: index) }
            let standard = value.ui == .standard && value.messages == .standard && value.code == .standard && value.density == .standard
            sizes.summary = standard ? L10n.text("默认") : L10n.text("自定义")
            let fonts = TranscriptTypography(messageScale: value.messageScale, codeScale: value.codeScale,
                                             uiScale: value.uiScale, spacingScale: value.spacingScale)
            caption.font = value.uiFont(size: NSFont.systemFontSize, weight: .medium)
            message.font = fonts.body
            code.font = fonts.code
            preview.spacing = fonts.blockSpacing
            if width.doubleValue != value.composerWidthRatio { width.doubleValue = value.composerWidthRatio }
            percent.stringValue = value.composerWidthRatio.formatted(.percent.precision(.fractionLength(0)))
            ToolUI.availability(reset, blocked: value == AppearanceValues() ? L10n.text("当前已是默认外观。") : nil)
        }

        form.group()
        if #unavailable(macOS 26) {
            form.row(L10n.text("工具栏"), SettingsControls.button(L10n.text("自定义工具栏…")) { [weak self] in
                guard let self else { return }
                SettingsControls.sheet(self, ToolbarCustomizationController(), title: L10n.text("自定义工具栏"))
            })
        }

        form.add(diagnostics)
    }

    func refreshDiagnostics() {
        _ = view
        diagnosticsTask?.cancel()
        guard let transport = store.transport else {
            diagnostics.updateValue(L10n.text("配置暂不可用"))
            return
        }
        diagnosticsTask = Task { [weak self] in
            let outcome = await Task.detached { Result { try transport.telemetryCoordinator().binding.snapshot() } }.value
            guard !Task.isCancelled, let self else { return }
            switch outcome {
            case .success(let snapshot): diagnostics.updateValue(TelemetryStatus.summary(snapshot))
            case .failure(let error): diagnostics.updateValue(ClientTelemetry.message(error))
            }
        }
    }

    private let typography = SettingsFormView()
    private var choices: [AnyCancellable] = []

    private func choice<Value: Equatable>(_ label: String, values: [Value],
                                          key: WritableKeyPath<AppearanceValues, Value>,
                                          title: (Value) -> String) {
        let picker = SettingsSegments(label, options: values.map(title),
                                            selected: values.firstIndex(of: appearance.values[keyPath: key]) ?? 0) { [weak self] index in
            self?.appearance.values[keyPath: key] = values[index]
        }
        choices.append(appearance.$values.map { $0[keyPath: key] }.removeDuplicates().sink { [weak picker] value in
            if let index = values.firstIndex(of: value) { picker?.selectedSegment = index }
        })
        typography.row(label, picker)
    }
}
