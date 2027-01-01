import SwiftUI
import UIKit

extension HarnessExecutableHealth {
    struct UnavailableDetails {
        let reason: ExecutableFailure
        let actions: [ExecutableRemedy]
        let message: String

        var field: ExecutableField? {
            guard actions.contains(.redetect) else { return nil }
            switch reason {
            case .pinnedPathMissing(let field, _), .notExecutable(let field, _), .searchNotFound(let field, _),
                 .versionOutOfRange(let field, _, _, _), .nodeMissing(let field, _),
                 .nodeVersionUnsupported(let field, _, _, _), .probeTimeout(let field, _),
                 .installationInvalid(let field, _, _, _), .versionProbeFailed(let field, _, _):
                return field
            case .authenticationRequired, .unknown:
                return nil
            }
        }
    }
}

struct DeviceExecutableSettings: View {
    @ObservedObject var lists: DeviceLists

    var body: some View {
        ForEach(lists.browsers, id: \.peer) { browser in
            if browser.runtimes.contains(where: { browser.problem($0.id) != nil }) {
                Section(lists.deviceName(browser.peer)) {
                    NavigationLink(L10n.text("代理")) {
                        List { ExecutableHealthSection(browser: browser) }
                            .navigationTitle(lists.deviceName(browser.peer))
                    }
                }
            }
        }
    }
}

struct ExecutableHealthSection: View {
    @ObservedObject var browser: ConversationBrowserModel

    var body: some View {
        Section(L10n.text("代理")) {
            ForEach(browser.runtimes, id: \.id) { runtime in
                if let issue = browser.problem(runtime.id) {
                    ExecutableHealthRow(browser: browser, runtime: runtime, issue: issue)
                } else if case .available(let resolved)? = browser.executableHealth[runtime.id] {
                    LabeledContent(runtime.name, value: resolved.compactMap(\.version).joined(separator: L10n.text("、")))
                }
            }
        }
    }
}

private struct ExecutableHealthRow: View {
    let browser: ConversationBrowserModel
    let runtime: RuntimeInstance
    let issue: HarnessExecutableHealth.UnavailableDetails
    @State private var candidates: [ExecutableCandidate]?
    @State private var busy = false
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(runtime.name)
            Text(L10n.text(issue.message)).font(.caption).foregroundStyle(.secondary)
            if let failure { Text(failure).font(.caption).foregroundStyle(.secondary) }
            if let field = issue.field, supports(field) {
                Button(L10n.text("重新检测")) { detect(field) }.buttonStyle(.borderless).disabled(busy)
                if let candidates {
                    if candidates.isEmpty { Text(L10n.text("未找到候选程序")).font(.caption) }
                    ForEach(candidates, id: \.path) { candidate in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(candidate.path).font(.caption.monospaced())
                            if let version = candidate.version { Text(version).font(.caption) }
                            Button(L10n.text("应用此路径")) { apply(candidate, field: field) }
                                .buttonStyle(.borderless).disabled(busy || !candidate.supported)
                        }
                    }
                    Button(L10n.text("取消")) { self.candidates = nil }.buttonStyle(.borderless)
                }
            } else {
                Button(L10n.text("重试")) { Task { await browser.refresh() } }.buttonStyle(.borderless)
            }
        }
    }

    private func supports(_ field: ExecutableField) -> Bool {
        browser.supportsExecutableDiscovery(runtime, field: field)
    }

    private func detect(_ field: ExecutableField) {
        busy = true; failure = nil
        Task {
            defer { busy = false }
            do { candidates = try await browser.detectExecutable(runtime, field: field) }
            catch { failure = L10n.diagnostic(error.localizedDescription) }
        }
    }

    private func apply(_ candidate: ExecutableCandidate, field: ExecutableField) {
        busy = true; failure = nil
        Task {
            defer { busy = false }
            do {
                try await browser.applyExecutable(candidate, runtime: runtime, field: field)
                candidates = nil
            } catch { failure = L10n.diagnostic(error.localizedDescription) }
        }
    }
}

extension ConversationBrowserModel {
    func supportsExecutableDiscovery(_ runtime: RuntimeInstance, field: ExecutableField) -> Bool {
        runtime.settings["cohubAgentOf"] == nil &&
            runtimeTypes.first { $0.id == runtime.typeId }?.fields.contains {
                $0.key == (field == .binary ? "binary" : "nodeBinary") && $0.executableDiscovery != nil
            } == true
    }

    func detectExecutable(_ runtime: RuntimeInstance, field: ExecutableField) async throws -> [ExecutableCandidate] {
        try await client.application(peer, operation: .configurationRead) {
            try $0.redetectRuntimeExecutable(runtime: runtime, field: field)
        }
    }

    func applyExecutable(_ candidate: ExecutableCandidate, runtime: RuntimeInstance, field: ExecutableField) async throws {
        let key = field == .binary ? "binary" : "nodeBinary"
        _ = try await client.application(peer, operation: .configurationWrite) { app in
            guard let saved = try app.listAgentHarnesses().harnesses.first(where: { $0.id == runtime.id }),
                  saved.settings[key] == runtime.settings[key],
                  case .bound(let id, let home) = saved.runtimeBinding else {
                throw CocoaError(.fileWriteUnknown)
            }
            var settings = saved.settings
            settings[key] = candidate.path
            return try app.upsertAgentHarness(harness: AgentHarnessInput(
                id: saved.id, name: saved.name, enabled: saved.enabled, typeId: saved.typeId,
                gatewayId: saved.gatewayId, runtimeId: id, home: home,
                settings: settings, launch: nil))
        }
        await refresh()
    }
}

final class DeviceExecutableViewController: DeviceSettingsListController {
    private let browser: ConversationBrowserModel
    private let runtimeID: String?
    private let redetectOnOpen: Bool
    private var discovery: (runtime: RuntimeInstance, field: ExecutableField, candidates: [ExecutableCandidate])?
    private var busy = false
    private var failure: String?

    init(browser: ConversationBrowserModel, name: String, runtimeID: String? = nil, redetect: Bool = false) {
        self.browser = browser
        self.runtimeID = runtimeID
        self.redetectOnOpen = redetect
        super.init(nibName: nil, bundle: nil)
        title = name
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        browser.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
        if redetectOnOpen, let runtimeID { select("detect:" + runtimeID) }
    }

    override func sections() -> [(String, [Row])] {
        var rows: [Row] = []
        for runtime in browser.runtimes where runtimeID == nil || runtimeID == runtime.id {
            if let issue = browser.problem(runtime.id) {
                rows.append(Row(id: "issue:" + runtime.id, title: runtime.name, detail: L10n.text(issue.message),
                                symbol: "exclamationmark.triangle"))
                if let field = issue.field, browser.supportsExecutableDiscovery(runtime, field: field) {
                    rows.append(Row(id: "detect:" + runtime.id, title: L10n.text("重新检测"), enabled: !busy, action: true))
                } else {
                    rows.append(Row(id: "retry:" + runtime.id, title: L10n.text("重试"), enabled: !busy, action: true))
                }
            } else if case .available(let resolved)? = browser.executableHealth[runtime.id] {
                rows.append(Row(id: "available:" + runtime.id, title: runtime.name,
                                detail: resolved.compactMap(\.version).joined(separator: L10n.text("、"))))
            }
        }
        if let failure { rows.append(Row(id: "failure", title: failure)) }
        var result = [(L10n.text("代理"), rows)]
        if let discovery {
            var candidates = discovery.candidates.enumerated().map { index, candidate in
                Row(id: "candidate:\(index)", title: candidate.path, detail: candidate.version,
                    enabled: candidate.supported && !busy, menu: true)
            }
            if candidates.isEmpty { candidates.append(Row(id: "empty", title: L10n.text("未找到候选程序"))) }
            candidates.append(Row(id: "cancel", title: L10n.text("取消"), enabled: !busy, action: true))
            result.append((discovery.runtime.name, candidates))
        }
        return result
    }

    override func select(_ id: String) {
        if id == "cancel" { discovery = nil; refreshRows(); return }
        if id.hasPrefix("retry:") { run { await self.browser.refresh() }; return }
        guard let runtime = browser.runtimes.first(where: { "detect:" + $0.id == id }),
              let field = browser.problem(runtime.id)?.field, browser.supportsExecutableDiscovery(runtime, field: field) else { return }
        discovery = nil
        run {
            let candidates = try await self.browser.detectExecutable(runtime, field: field)
            self.discovery = (runtime, field, candidates)
        }
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard let discovery, let index = discovery.candidates.indices.first(where: { id == "candidate:\($0)" }),
              discovery.candidates[index].supported else { return [] }
        return [UIAction(title: L10n.text("应用此路径")) { [weak self] _ in
            guard let self else { return }
            run {
                try await self.browser.applyExecutable(discovery.candidates[index], runtime: discovery.runtime, field: discovery.field)
                self.discovery = nil
            }
        }]
    }

    private func run(_ operation: @escaping () async throws -> Void) {
        guard !busy else { return }
        busy = true
        failure = nil
        refreshRows()
        Task {
            defer { busy = false; refreshRows() }
            do { try await operation() }
            catch { failure = L10n.diagnostic(error.localizedDescription) }
        }
    }
}
