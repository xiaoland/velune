import Foundation
import Network

enum LocalQuit {
    static let responseLimit = 65_536

    // Use the OS-provided private directory for this user, independent of the caller's TMPDIR.
    static func socketPath(pid: pid_t) throws -> String {
        var directory = [CChar](repeating: 0, count: Int(PATH_MAX))
        let length = confstr(_CS_DARWIN_USER_TEMP_DIR, &directory, directory.count)
        guard length > 0, length <= directory.count else { throw CocoaError(.fileNoSuchFile) }
        let base = URL(fileURLWithFileSystemRepresentation: directory, isDirectory: true, relativeTo: nil)
        return base.appendingPathComponent("velune-quit-\(pid).sock").path
    }

    @MainActor
    final class Listener {
        private let path: String
        private let listener: NWListener

        init(ready: (@MainActor @Sendable () -> Void)? = nil,
             reportError: @escaping @Sendable (NWError) -> Void,
             request: @escaping @MainActor @Sendable (@escaping (String) -> Void) -> Void) throws {
            path = try socketPath(pid: getpid())
            // A previous process with this PID may have exited without unlinking its socket.
            unlink(path)
            let parameters = NWParameters.tcp
            parameters.requiredLocalEndpoint = .unix(path: path)
            listener = try NWListener(using: parameters)
            listener.stateUpdateHandler = { state in
                if case .ready = state { MainActor.assumeIsolated { ready?() } }
                if case .failed(let error) = state { reportError(error) }
            }
            listener.newConnectionHandler = { connection in
                connection.start(queue: .main)
                MainActor.assumeIsolated {
                    request { reason in
                        let data = Data(reason.utf8.prefix(responseLimit))
                        connection.send(content: data, contentContext: .finalMessage, isComplete: true,
                                        completion: .contentProcessed { _ in connection.cancel() })
                    }
                }
            }
            listener.start(queue: .main)
        }

        func stop() {
            listener.cancel()
            unlink(path)
        }
    }
}
