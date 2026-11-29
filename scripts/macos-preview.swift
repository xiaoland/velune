import AppKit
import SwiftUI

@main struct MacPreview {
    @MainActor static func main() throws {
        let application = NSApplication.shared
        _ = application.setActivationPolicy(.prohibited)
        guard application.activationPolicy() == .prohibited && !application.isActive else {
            throw PreviewError.appActivated
        }

        // ImageRenderer cannot draw the AppKit-backed button used by ReadFailureNotice.
        // A windowless host preserves the native control in the snapshot.
        let host = NSHostingView(rootView: ReadRecoveryPreview().environment(\.colorScheme, .light))
        host.frame.size = host.fittingSize
        host.layoutSubtreeIfNeeded()
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { throw PreviewError.noImage }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { throw PreviewError.noImage }
        guard !application.isActive, application.windows.isEmpty else {
            throw PreviewError.appActivated
        }

        try png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
    }
}

private enum PreviewError: LocalizedError {
    case appActivated
    case noImage

    var errorDescription: String? {
        switch self {
        case .appActivated: "离屏渲染进程进入前台或创建窗口"
        case .noImage: "离屏渲染未生成 PNG"
        }
    }
}

private struct ReadRecoveryPreview: View {
    var body: some View {
        VStack(spacing: 16) {
            notice("可重试", refreshing: false)
            notice("重试中", refreshing: true)
        }
        .padding(16)
        .frame(width: 360)
        .background(Color(nsColor: .windowBackgroundColor))
    }

    private func notice(_ state: String, refreshing: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(state).uiFont(.caption).foregroundStyle(.secondary)
            ReadFailureNotice(
                title: "无法读取资源库",
                detail: "连接已断开，请检查网络后重试。",
                retryDisabled: refreshing,
                retry: {}
            )
            .background(.background, in: RoundedRectangle(cornerRadius: 8))
        }
    }
}
