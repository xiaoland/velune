#if DEBUG
import CryptoKit
import UIKit

@MainActor
enum Acceptance {
    static var enabled: Bool { ProcessInfo.processInfo.arguments.contains("--acceptance") }
    private static var started = false
    private static var running = false
    static var pollingOnly = false
    /// The focused transcript's scroll geometry, for layout checks.
    @MainActor static var transcriptGeometry = ""
    static var directory: URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0].appendingPathComponent("acceptance", isDirectory: true)
    }

    static func start() {
        guard enabled, !started, let bundleID = Bundle.main.bundleIdentifier else { return }
        started = true
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        CFNotificationCenterAddObserver(CFNotificationCenterGetDarwinNotifyCenter(), nil, { _, _, _, _, _ in
            Task { @MainActor in await Acceptance.run() }
        }, (bundleID + ".acceptance") as CFString, nil, .deliverImmediately)
        log("ready")
        writeDeploymentProof()
        suppressSoftwareKeyboard()
        if ProcessInfo.processInfo.arguments.contains("--acceptance-selftest") { verifyProblemRecovery() }
    }

    private static func writeDeploymentProof() {
        guard let nonce = ProcessInfo.processInfo.environment["VELUNE_ACCEPTANCE_DEPLOYMENT_NONCE"],
              nonce.utf8.count == 32,
              nonce.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
              let bundleID = Bundle.main.bundleIdentifier,
              let executable = Bundle.main.executableURL else { return }
        let resources = Bundle.main.bundleURL.appendingPathComponent("_CodeSignature/CodeResources")
        do {
            let hashes = try [executable, resources].map { url in
                let data = try Data(contentsOf: url, options: .mappedIfSafe)
                return SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            }
            let proof = ([nonce, bundleID] + hashes).joined(separator: "\n") + "\n"
            try proof.write(to: directory.appendingPathComponent("deployment-proof.txt"), atomically: true, encoding: .utf8)
        } catch {
            log("deployment proof unavailable")
        }
    }

    static let roots = NSHashTable<RootViewController>.weakObjects()

    struct Step: Decodable {
        var input: String?
        var op: String
        var name: String?
        var text: String?
        var placement: String?
        var seconds: Double?
        var modifiers: [String]?
        var count: Int?
        var parallel: Int?
    }

    static func run() async {
        guard !running else { return log("busy") }
        running = true
        defer { running = false }
        let url = directory.appendingPathComponent("request.json")
        guard let data = try? Data(contentsOf: url), let steps = try? JSONDecoder().decode([Step].self, from: data) else { return log("no request") }
        try? FileManager.default.removeItem(at: url)
        for step in steps {
            await perform(step)
            try? await Task.sleep(for: .milliseconds(350))
        }
        log("done")
    }

    /// Every new step declares whether it needs a peer filter or also needs
    /// the focused conversation to match that filter.
    enum Scope { case window, filteredDevice, focusedConversation }

    enum Operation: String {
        case open, manage, group, drop
        case text, key, send, runtime, dequeue, device
        case keycommand, command, tool, attach, attachments, pair, peer, enable
        case notice, model, row, language, alert, forget, pane, close
        case resize, palette, latency, reads, lists, until, edit, fork
        case find, selftest, appearance, push, publishes, wait, snapshot, dump
        case pairCheck = "pair-check"
        case listRefresh = "list-refresh"
        case sendWithCatalog = "send-with-catalog"
        case problem

        var scope: Scope {
            switch self {
            case .open, .manage, .group, .drop, .listRefresh, .problem: .filteredDevice
            case .text, .key, .send, .runtime, .dequeue, .device, .sendWithCatalog: .focusedConversation
            case .keycommand, .command, .tool, .attach, .attachments, .pair, .pairCheck, .peer, .enable, .notice, .model, .row, .language,
                 .alert, .forget, .pane, .close, .resize, .palette, .latency, .reads, .lists, .until, .edit,
                 .fork, .find, .selftest, .appearance, .push, .publishes, .wait, .snapshot, .dump: .window
            }
        }
    }

    private static func perform(_ step: Step) async {
        guard let operation = Operation(rawValue: step.op) else { return log("unknown op \(step.op)") }
        let root = activeRoot
        let workspace = root?.acceptanceWorkspace
        let controller = workspace?.controller ?? (WorkspaceCommand.legacyInterface ? WorkspaceController.current : nil)
        let windowStore = root?.acceptanceWindowStore ?? controller?.windowStore
        if operation.scope != .window {
            guard let controller, let filter = controller.windowStore.filter else { return log("\(step.op): choose one device with a peer step first") }
            if operation.scope == .focusedConversation, let model = controller.model, model.peer != filter {
                return log("\(step.op): the focused conversation is on another device")
            }
        }
        switch operation {
        case .keycommand:
            guard let root else { return log("keycommand: no active UIKit window") }
            runKeyCommand(step, root: root)
        case .command:
            guard let name = step.name, let command = WorkspaceCommand(rawValue: name) else { return log("unknown command \(step.name ?? "")") }
            let possible = controller?.canPerform(command) ?? false
            controller?.perform(command)
            log("command \(name) possible=\(possible)")
        case .tool: placeTool(step, workspace: workspace)
        case .open: open(step, controller: controller)
        case .text: setText(step, controller: controller, workspace: workspace)
        case .attach: addAttachment(step, controller: controller)
        case .attachments: await readAttachments(controller: controller)
        case .key: pressReturn(step, controller: controller, workspace: workspace)
        case .send:
            guard let composer = workspace?.acceptancePanes.acceptanceConversation?.acceptanceComposer,
                  composer.model === controller?.model else { return log("send: no rendered composer") }
            log("send button taken=\(composer.acceptanceSend())")
        case .pair: await pair(step, windowStore: windowStore)
        case .pairCheck: await checkPairing(step, windowStore: windowStore)
        case .listRefresh:
            guard let controller else { return log("list-refresh: no workspace") }
            await controller.lists.refresh()
            log("list-refresh completed")
        case .problem: handleProblem(step, root: root, controller: controller)
        case .peer: filterByPeer(step, windowStore: windowStore)
        case .enable: await setDeviceEnabled(step, windowStore: windowStore)
        case .group: groupRows(step, controller: controller)
        case .manage: manageRow(step, controller: controller)
        case .runtime: chooseRuntime(step, controller: controller)
        case .notice: tapNotice(step, root: root)
        case .model: chooseModel(step, controller: controller)
        case .row: tapRow(step, root: root)
        case .language: setLanguage(step, root: root)
        case .alert: tapAlert(step, root: root)
        case .forget: await forget(step, windowStore: windowStore)
        case .device: chooseDevice(step, controller: controller)
        case .dequeue: await dequeue(controller: controller)
        case .sendWithCatalog: await sendWithCatalog(step, controller: controller)
        case .pane: focusPane(step, controller: controller, workspace: workspace)
        case .drop: drop(step, controller: controller, workspace: workspace)
        case .close: closeTabs(step, controller: controller)
        case .resize: resize(step, controller: controller)
        case .palette:
            controller?.palette = nil
            log("palette closed")
        case .latency: await measureLatency(step, controller: controller)
        case .reads: await measureReads(step, controller: controller)
        case .lists: await measureLists(step, controller: controller)
        case .until: await measureChanges(step, controller: controller)
        case .edit: edit(step, controller: controller)
        case .fork: fork(step, controller: controller)
        case .find: find(step, controller: controller)
        case .selftest:
            _ = PreviewData.model()
            log("selftest passed")
        case .appearance: setAppearance(step)
        case .push:
            pollingOnly = step.text == "off"
            log("push \(pollingOnly ? "off" : "on")")
        case .publishes: await countPublications(step, controller: controller)
        case .wait:
            try? await Task.sleep(for: .seconds(step.seconds ?? 1))
        case .snapshot:
            snapshot(step.name ?? "shot")
        case .dump:
            await dump(step.name ?? "state", root: root, controller: controller)
        }
    }

    private static func verifyProblemRecovery() {
        precondition(problemRecoveryButtons([.retry], listRead: true, canUsePeer: true) == [.reloadList])
        precondition(problemRecoveryButtons([.retry], listRead: false, canUsePeer: true).isEmpty)
        let refresh: [RecoveryAction] = [.refresh, .retry]
        precondition(problemRecoveryButtons(refresh, listRead: true, canUsePeer: true) == [.reloadList])
        precondition(problemRecoveryButtons(refresh, listRead: false, canUsePeer: true) == [.refresh])
        let conversations: [RecoveryAction] = [.stopWork(conversationId: "one"), .viewConversation(conversationId: "one"), .viewConversation(conversationId: "two")]
        precondition(problemRecoveryButtons(conversations, listRead: false, canUsePeer: true) == [.conversation("one"), .conversation("two")])
        precondition(problemRecoveryButtons(conversations, listRead: false, canUsePeer: false).isEmpty)
        let settings: [RecoveryAction] = [.copyDiagnostics, .signIn(target: "agent"), .openSettings(target: "missing"),
                                         .openSettings(target: "agent"), .openSettings(target: "other")]
        precondition(problemRecoveryButtons(settings, listRead: true, canUsePeer: true, settings: ["agent": true, "other": false])
                     == [.settings("agent", redetect: true), .settings("other", redetect: false)])
        log("problem recovery selftest passed")
    }

    static func log(_ line: String) {
        let file = directory.appendingPathComponent("log.txt")
        let text = ISO8601DateFormatter().string(from: Date()) + " " + line + "\n"
        if let handle = try? FileHandle(forWritingTo: file) {
            handle.seekToEndOfFile(); handle.write(Data(text.utf8)); try? handle.close()
        } else { try? Data(text.utf8).write(to: file) }
    }
}
#endif
