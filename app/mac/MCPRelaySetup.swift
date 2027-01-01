import Foundation

enum MCPRelaySetupAddress {
    static func mcpURL(_ value: String) -> URL? { url(value, paths: ["/mcp"], schemes: ["https"]) }

    static func relayURL(_ value: String, allowsHTTP: Bool = false) -> URL? {
        guard let url = url(value, paths: ["", "/"], schemes: allowsHTTP ? ["https", "http"] : ["https"]) else { return nil }
        return relayOrigin(for: url)
    }

    static func relayOrigin(for url: URL) -> URL? {
        guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        components.scheme = components.scheme?.lowercased()
        components.host = components.host?.lowercased()
        if (components.scheme == "https" && components.port == 443) || (components.scheme == "http" && components.port == 80) {
            components.port = nil
        }
        components.path = "/"
        return components.url
    }

    static func gatewayKey(_ value: String) -> String? {
        let key = value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard key.utf8.count == 64,
              key.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return nil }
        return key
    }

    private static func url(_ value: String, paths: Set<String>, schemes: Set<String>) -> URL? {
        let value = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.contains(where: \.isWhitespace),
              let components = URLComponents(string: value),
              let scheme = components.scheme?.lowercased(), schemes.contains(scheme),
              let host = components.host, !host.isEmpty,
              components.user == nil, components.password == nil, components.query == nil, components.fragment == nil,
              paths.contains(components.percentEncodedPath), components.port.map({ (1...65535).contains($0) }) ?? true,
              let url = components.url else { return nil }
        return url
    }
}

struct MCPRelaySetupSummary: Equatable {
    private(set) var relayURL: URL?
    private(set) var mcpURL: URL?
    private(set) var gatewayPublicKey: String?

    static func parse(_ text: String) -> Self {
        var summary = Self()
        let markup = CharacterSet(charactersIn: " \t*`_")
        let valueDelimiters = CharacterSet(charactersIn: " \t*`\"'“”")
        for line in text.split(whereSeparator: \.isNewline) {
            guard let separator = line.firstIndex(where: { ":：=".contains($0) }) else { continue }
            let key = line[..<separator].trimmingCharacters(in: markup.union(CharacterSet(charactersIn: "-•")))
                .lowercased()
            let value = line[line.index(after: separator)...].trimmingCharacters(in: valueDelimiters)
            switch key {
            case "relay_url", "relay url", "中继地址", "中繼位址": summary.relayURL = MCPRelaySetupAddress.relayURL(value) ?? summary.relayURL
            case "mcp_url", "mcp url", "mcp 地址", "mcp 位址": summary.mcpURL = MCPRelaySetupAddress.mcpURL(value) ?? summary.mcpURL
            case "gateway_public_key", "gateway public key", "网关公钥", "閘道公鑰":
                summary.gatewayPublicKey = MCPRelaySetupAddress.gatewayKey(value) ?? summary.gatewayPublicKey
            default: break
            }
        }
        return summary
    }
}

enum MCPRelaySetupPrompt {
    static func build(deviceName: String, deviceID: String, existingRelayURLs: [String],
                      configuredMCPURL: URL?, configuredGatewayID: String?) -> String {
        let relays = existingRelayURLs.compactMap { MCPRelaySetupAddress.relayURL($0, allowsHTTP: true) }.map(\.absoluteString)
        let gatewayURL = configuredMCPURL.flatMap { MCPRelaySetupAddress.mcpURL($0.absoluteString) }
        let gatewayID = configuredGatewayID.flatMap(MCPRelaySetupAddress.gatewayKey)
        let current = [
            L10n.text("本机已有中继：{value}", relays.isEmpty ? L10n.text("无") : relays.joined(separator: L10n.text("、"))),
            gatewayURL.map { L10n.text("已配置的 MCP 地址：{value}", $0.absoluteString) },
            gatewayID.map { L10n.text("已配置的网关公钥：{value}", $0) },
        ].compactMap { $0 }.joined(separator: "\n")
        let sectionName = L10n.text("对应区段名")
        let example = #"{"kind":"section","value":{"section":"\#(sectionName)","value":{…}}}"#
        return """
        \(L10n.text("请协助我为 Velune 部署或更新自建中继与 OAuth 保护的 MCP 网关。"))

        device_name: \(deviceName)
        device_id: \(deviceID)
        \(current)

        1. \(L10n.text("先用 Velune MCP 的 velune_read 读取本机两项设置，取得各自的 revision："))
           velune://devices/\(deviceID)/settings/remote_relay
           velune://devices/\(deviceID)/settings/mcp_gateway
        2. \(L10n.text("与我确认目标服务器、域名、TLS 和反向代理，以及 OIDC / OAuth 提供商。按 Velune 仓库 app/remote-relay/deploy/ 中的模板部署或更新 velune-relay，复用现有网关身份，并把这台 Mac 的 device_id 登记到 MCP 设备清单。"))
        3. \(L10n.text("启动前以服务用户运行以下命令。上线后核对 /healthz、/.well-known/oauth-protected-resource/mcp，并确认匿名访问 /mcp 返回 HTTP 401。"))
           velune-relay --config-path /etc/velune-relay/relay.toml --mcp-config /etc/velune-relay/mcp.toml --check
           velune-relay print-gateway-id --mcp-config /etc/velune-relay/mcp.toml
        4. \(L10n.text("使用 velune_configure 直接写回本机。action 设为 update，if_revision 填各项设置刚读取的十进制 revision。value 使用 {value}。", example))
           - \(L10n.text("remote_relay：用 add_urls 添加实际中继根地址。中继要求认证时，用 set_credential 提供 url 和 token_file（本机受保护令牌文件的绝对路径）或只写 token，两者只填一个。明文令牌和 OAuth 密钥不得出现在聊天、摘要或日志中。"))
           - \(L10n.text("mcp_gateway：填写实际 mcp_url 和 print-gateway-id 返回的 gateway_id。"))
           \(L10n.text("如遇修订冲突，请重新读取并核对已有修改后再提交。对两个引用分别调用 velune_configure，action 设为 validate。核对中继已应用及可达、所需令牌已配置，以及 oauth_metadata 为 verified。"))
        5. \(L10n.text("向我报告实际配置与检查结果。提示我打开 Velune「设置 → 设备 → 会话共享 → MCP」，亲自打开「允许 MCP 访问本机」和所需权限。直接写回完成后无需复制粘贴；如果当前环境无法使用本机 MCP，请说明原因并提供仅含中继地址、MCP 地址与网关公钥的手动配置摘要。"))
        """
    }

    static func deviceRegistration(deviceName: String, deviceID: String) -> String {
        let latin = deviceName.applyingTransform(.toLatin, reverse: false) ?? deviceName
        let ascii = latin.folding(options: .diacriticInsensitive, locale: Locale(identifier: "en_US_POSIX")).lowercased()
        let slug = ascii.split { character in
            guard let byte = character.asciiValue else { return true }
            return !(48...57).contains(byte) && !(97...122).contains(byte)
        }.joined(separator: "-")
        return """
        [[devices]]
        alias = "\(slug.isEmpty ? "mac" : slug)"
        device_id = "\(deviceID)"
        """
    }
}
