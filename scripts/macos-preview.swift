import AppKit

@main struct MacPreview {
    @MainActor static func main() throws {
        guard Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true else {
            throw PreviewError.appActivated
        }
        let application = NSApplication.shared
        _ = application.setActivationPolicy(.prohibited)
        try checkBackground(application)

        let bounds = NSRect(x: 0, y: 0, width: 360, height: 166)
        let canvas = NSView(frame: bounds)
        canvas.appearance = NSAppearance(named: .aqua)
        addNotice("可重试", refreshing: false, to: canvas, at: 90)
        addNotice("重试中", refreshing: true, to: canvas, at: 16)
        canvas.wantsLayer = true
        canvas.effectiveAppearance.performAsCurrentDrawingAppearance {
            canvas.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        }
        canvas.layoutSubtreeIfNeeded()
        guard let bitmap = canvas.bitmapImageRepForCachingDisplay(in: bounds) else { throw PreviewError.noImage }
        canvas.cacheDisplay(in: bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { throw PreviewError.noImage }
        try checkBackground(application)
        try png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
    }

    @MainActor private static func addNotice(_ state: String, refreshing: Bool, to canvas: NSView, at bottom: CGFloat) {
        let label = NSTextField(labelWithString: state)
        label.font = AppearancePreferences.shared.values.uiFont(size: 10)
        label.textColor = .secondaryLabelColor
        label.sizeToFit()
        label.setFrameOrigin(NSPoint(x: 16, y: bottom + 48))
        canvas.addSubview(label)
        let failure = ReadFailureView(title: "无法读取资源库", detail: "连接已断开，请检查网络后重试。",
                                      retryDisabled: refreshing, retry: {})
        failure.frame = NSRect(x: 16, y: bottom, width: canvas.bounds.width - 32, height: 48)
        canvas.addSubview(failure)
    }

    @MainActor private static func checkBackground(_ application: NSApplication) throws {
        guard application.activationPolicy() == .prohibited, !application.isActive, application.windows.isEmpty,
              NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier else {
            throw PreviewError.appActivated
        }
    }
}

private enum PreviewError: LocalizedError {
    case appActivated
    case noImage

    var errorDescription: String? {
        switch self {
        case .appActivated: "离屏渲染需要后台专用进程，且不得进入前台或创建窗口"
        case .noImage: "离屏渲染未生成 PNG"
        }
    }
}
