import Foundation
import VeluneBindings

struct RuntimeCommandTarget {
    let runtimeID: String
    let name: String
    let lifecycle: RuntimeInstanceLifecycle
}

struct RuntimeCommandDraft {
    struct Argument: Identifiable {
        let id = UUID()
        var value = ""
    }

    var program = ""
    var arguments: [Argument] = []
    var path = ""
    var timeout = "60"

    func request(runtimeID: String, workspaceID: String?, projectionPath: String?) -> WorkspaceCommandRequest? {
        let argv = [program] + arguments.map(\.value)
        guard optionalRuntimeSetting(program) != nil, !argv.contains(where: { $0.contains("\0") }),
              let path = projectionPath ?? optionalRuntimeSetting(path) else { return nil }
        var timeoutMs: UInt32?
        if let value = optionalRuntimeSetting(timeout) {
            guard let seconds = UInt32(value), (1...300).contains(seconds) else { return nil }
            timeoutMs = seconds * 1_000
        }
        return WorkspaceCommandRequest(workspaceId: workspaceID, runtimeId: runtimeID, runtimePath: path,
                                       argv: argv, environment: [:], timeoutMs: timeoutMs, stdin: nil)
    }
}
