#if DEBUG
import UIKit

extension Acceptance {
    static func snapshot(_ name: String) {
        let windows = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            .filter { $0.activationState == .foregroundActive || $0.activationState == .foregroundInactive }
            .flatMap(\.windows).filter { !$0.isHidden && $0.bounds.width > 0 }
        for (index, window) in windows.enumerated() {
            let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            }
            let file = directory.appendingPathComponent(windows.count > 1 ? "\(name)-\(index).png" : "\(name).png")
            try? image.pngData()?.write(to: file)
        }
        log("snapshot \(name) windows=\(windows.count)")
    }

    private static func describe(_ node: PaneLayout, _ layout: WorkspaceLayout) -> String {
        switch node {
        case .pane(let id): return "g\(layout.groups.firstIndex { $0.id == id } ?? -1)"
        case .split(let split):
            let parts = zip(split.fractions, split.children).map { String(format: "%.2f ", $0.0) + describe($0.1, layout) }
            return (split.axis == .horizontal ? "H(" : "V(") + parts.joined(separator: ", ") + ")"
        }
    }

    static func dump(_ name: String, root: RootViewController?, controller: WorkspaceController?) async {
        guard let windowStore = root?.acceptanceWindowStore ?? controller?.windowStore else { return log("dump: no active window") }
        let ui = root?.acceptanceReport
        var state: [String: Any] = [
            "device": windowStore.filterTitle,
            "filter": windowStore.filter.map { String($0.prefix(8)) } ?? "all",
            "controllers": windowStore.directory.state?.controllers.map { "\($0.peerId.prefix(8)) \($0.phase) err=\($0.errorCode ?? "-") via=\($0.viaDeviceIds.count) epoch=\($0.connectionEpoch)" } ?? [],
            "network": "\(String(describing: windowStore.directory.state?.network))".prefix(600).description,
            "interfaces": interfaces(),
            "pairings": windowStore.directory.state?.outgoingPairings.map { "\($0.peerId.prefix(8)) \($0.name) \($0.phase) code=\($0.verificationCode ?? "-")" } ?? [],
            "pairingPhases": windowStore.directory.state?.outgoingPairings.map { "\($0.phase)" } ?? [],
            "sessionHosts": windowStore.directory.peers.map(\.name),
            "contacts": windowStore.directory.state?.contacts.map { "\($0.peerId.prefix(8)) \($0.name) hostsSessions=\($0.hostsSessions)" } ?? [],
            "problemCount": ProblemStore.shared.items.count,
            "problemRepeats": ProblemStore.shared.items.map(\.count).reduce(0, +),
            "problems": ProblemStore.shared.items.prefix(6).map { $0.source + " | " + $0.detail.prefix(300) },
            "sidebarProblems": root?.acceptanceWorkspace?.acceptanceSidebar.acceptanceProblems ?? [],
        ]
        if let controller { state.merge(workspaceDump(controller)) { _, new in new } }
        if var ui {
            if let workspace = root?.acceptanceWorkspace {
                ui["docks"] = workspace.acceptanceDocks
                state["sidebar"] = ui["sidebar"]
                state["inspector"] = (ui["inspector"] as? [String: Any])?["panel"] ?? ""
                state["palette"] = ui["palette"] ?? ""
                state["transcriptGeometry"] = workspace.acceptancePanes.acceptanceConversation?.acceptanceTranscript.acceptanceGeometry ?? ""
            }
            state["ui"] = ui
        }
        do {
            let data = try JSONSerialization.data(withJSONObject: state, options: [.prettyPrinted, .sortedKeys])
            let file = directory.appendingPathComponent(name + ".json")
            try await Task.detached { try data.write(to: file, options: .atomic) }.value
            log("dump \(name)")
        } catch { log("dump failed \(name): \(error.localizedDescription)") }
    }

    private static func workspaceDump(_ controller: WorkspaceController) -> [String: Any] {
        let windowStore = controller.windowStore
        let layout = windowStore.layout
        var state: [String: Any] = [
            "axis": layout.axis.rawValue,
            "grid": describe(layout.grid, layout),
            "focusedGroup": layout.focusedIndex,
            "groups": layout.groups.map { group in
                ["selected": group.shown.map { windowStore.title(of: $0.target) } ?? "", "tabs": group.tabs.map { windowStore.title(of: $0.target) },
                 "back": group.shown?.back.count ?? 0, "forward": group.shown?.forward.count ?? 0] as [String: Any]
            },
            "closed": layout.closed.count,
            "listGroups": controller.lists.listSections.map { section in
                [section.deviceLabel, section.title].compactMap { $0 }.joined(separator: " — ") + " (\(section.rows.count)/\(section.total))"
                    + section.rows.compactMap { item in item.fork.flatMap { $0.depth > 0 || $0.hasChildren ? " ·\($0.depth)\($0.hasChildren ? ($0.expanded ? "▾" : "▸+\($0.hiddenDescendants)") : "") \(item.row.listed.conversation.title.displayText().prefix(16))" : nil } }.joined()
            },
            "listDevices": controller.lists.browsers.map { "\($0.peer.prefix(8)) loaded=\($0.loaded) failed=\($0.failed) push=\(controller.pushActive($0.peer))" },
            "transcriptGeometry": transcriptGeometry,
            "listActivity": controller.lists.browsers.map { browser in
                ["peer": String(browser.peer.prefix(8)),
                 "running": browser.active.filter { $0.running }.count]
            },
            "palette": controller.palette.map { "\($0)" } ?? "",
            "inspector": controller.inspectorVisible ? controller.inspectorPanel.rawValue : "",
            "sidebar": controller.sidebarVisible,
            "push": controller.model.map { controller.pushActive($0.peer) } ?? false,
            "connection": controller.model.map { windowStore.directory.status($0.peer) } ?? "",
            "managing": controller.lists.browsers.reduce(0) { $0 + $1.writes.ids.count },
        ]
        if let model = controller.model {
            var entry: [String: Any] = ["title": model.title, "draft": model.composer.draft, "isNew": model.isNew, "running": model.isRunning]
            entry["canSend"] = model.composer.canSend
            entry["primary"] = model.composer.primarySubmit.map { "\($0)" } ?? "none"
            entry["messages"] = model.snapshot?.messageIds.count ?? 0
            entry["conversationID"] = model.snapshot?.conversation.id ?? ""
            entry["runState"] = model.snapshot.map { "\($0.runState)" } ?? ""
            entry["transcript"] = model.snapshot?.messageIds.compactMap { id -> [String: Any]? in
                guard let message = model.message(id) else { return nil }
                return ["id": id, "role": "\(message.role)", "completed": message.completed,
                        "texts": message.blocks.compactMap { block -> String? in
                            if case .text(let text) = block { return text }
                            return nil
                        }]
            } ?? []
            entry["queue"] = model.presentedFollowUp?.queue.count ?? 0
            entry["outgoing"] = model.composer.transcriptOutgoing.map {
                ["id": $0.id, "text": $0.content.text, "acknowledged": $0.acknowledged]
            }
            entry["pendingQueue"] = model.composer.pendingQueuedMessages.map {
                ["id": $0.id, "submission": $0.submissionId ?? "", "text": $0.text]
            }
            entry["runtime"] = model.runtimeID
            entry["peer"] = String(model.peer.prefix(8))
            entry["models"] = model.composer.catalog.models.count
            entry["failure"] = model.failure ?? ""
            entry["busy"] = model.busy
            entry["sending"] = model.composer.sending ?? ""
            entry["loading"] = model.loading
            entry["loadingModels"] = model.composer.catalog.loading
            entry["inputLock"] = model.composer.inputLockMessage ?? ""
            state["model"] = entry
        }
        return state
    }

    private static func interfaces() -> [String] {
        var result: [String] = []
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return result }
        defer { freeifaddrs(list) }
        for pointer in sequence(first: first, next: { $0.pointee.ifa_next }) {
            let entry = pointer.pointee
            guard let address = entry.ifa_addr, address.pointee.sa_family == UInt8(AF_INET) || address.pointee.sa_family == UInt8(AF_INET6) else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            getnameinfo(address, socklen_t(address.pointee.sa_len), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST)
            result.append(String(cString: entry.ifa_name) + " " + String(cString: host))
        }
        return result
    }
}
#endif
