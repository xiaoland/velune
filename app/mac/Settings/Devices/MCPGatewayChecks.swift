import AppKit

enum MCPGatewayChecks {
    struct CheckRow {
        enum Status {
            case passed, failed, pending, skipped, info
            var label: String {
                switch self {
                case .passed: L10n.text("通过")
                case .failed: L10n.text("未通过")
                case .pending: L10n.text("检查中")
                case .skipped: L10n.text("未检查")
                case .info: L10n.text("提示")
                }
            }
            var icon: String {
                switch self {
                case .passed: "checkmark.circle.fill"
                case .failed: "exclamationmark.circle.fill"
                case .pending: "clock"
                case .skipped: "minus.circle"
                case .info: "info.circle"
                }
            }
            var color: NSColor {
                switch self {
                case .passed: .systemGreen
                case .failed: .systemOrange
                case .pending, .skipped, .info: .secondaryLabelColor
                }
            }
        }
        let title: String
        let detail: String
        let status: Status
    }

    @MainActor static func resultsView(_ results: [CheckRow]) -> NSGridView {
        let rows: [[NSView]] = results.map { result in
            let image = NSImageView(image: NSImage(systemSymbolName: result.status.icon, accessibilityDescription: nil) ?? NSImage())
            image.contentTintColor = result.status.color
            image.setAccessibilityElement(false)
            return [
                SettingsControls.label(result.title),
                SettingsControls.label(result.detail, secondary: true),
                image,
                SettingsControls.label(result.status.label, secondary: true),
            ]
        }
        let grid = NSGridView(views: rows)
        grid.columnSpacing = 10
        grid.rowSpacing = 8
        grid.column(at: 0).width = 130
        grid.column(at: 2).width = 16
        grid.column(at: 3).width = 48
        for index in 0..<4 { grid.column(at: index).xPlacement = index == 2 ? .center : .fill }
        return grid
    }

    static func checkMetadata(mcpURL: URL, origin: URL) async -> String? {
        struct Metadata: Decodable { let resource: String }
        let endpoint = origin.appending(path: ".well-known/oauth-protected-resource/mcp")
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 4
        config.timeoutIntervalForResource = 5
        let session = URLSession(configuration: config)
        defer { session.finishTasksAndInvalidate() }
        do {
            let (data, response) = try await session.data(from: endpoint)
            guard let http = response as? HTTPURLResponse else { return L10n.text("未收到 HTTP 响应。请检查 HTTPS 服务。") }
            guard http.url == endpoint else { return L10n.text("元数据请求被重定向。请检查反向代理路由。") }
            guard http.statusCode == 200 else { return L10n.text("HTTP {value}。请检查元数据端点的反向代理路由。", http.statusCode) }
            guard let metadata = try? JSONDecoder().decode(Metadata.self, from: data) else {
                return L10n.text("响应缺少有效的 resource 字段。请检查 MCP 网关配置。")
            }
            return metadata.resource == mcpURL.absoluteString ? nil : L10n.text("resource 与 MCP 地址不一致。请核对服务端 resource。")
        } catch {
            return L10n.text("无法连接。请检查域名、TLS 和网关，部署完成后可重新检查。")
        }
    }
}
