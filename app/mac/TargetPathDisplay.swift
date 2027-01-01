/// Only shorten paths for display. The path belongs to the target environment,
/// so resolving it against the Mac's working directory or HOME would be wrong.
enum TargetPathDisplay {
    static func path(_ value: String, keeping count: Int = 2) -> String {
        guard value.hasPrefix("/") else { return value }
        let parts = value.split(separator: "/")
        guard parts.count > count else { return value }
        return "…/" + parts.suffix(count).joined(separator: "/")
    }

    static func program(_ value: String) -> String {
        guard value.hasPrefix("/"), let name = value.split(separator: "/").last else { return value }
        return String(name)
    }
}
