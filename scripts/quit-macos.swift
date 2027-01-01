import AppKit
import Network

@main
enum QuitMac {
    static func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data((message + " 未替换应用。\n").utf8))
        exit(1)
    }

    @MainActor static func main() {
        guard CommandLine.arguments.count == 3 else {
            fail("用法：velune-quit <bundle-id> <应用绝对路径>")
        }
        let identifier = CommandLine.arguments[1]
        let destination = URL(fileURLWithPath: CommandLine.arguments[2]).standardizedFileURL.resolvingSymlinksInPath()
        let applications = NSRunningApplication.runningApplications(withBundleIdentifier: identifier).filter {
            $0.bundleURL?.standardizedFileURL.resolvingSymlinksInPath() == destination && !$0.isTerminated
        }
        guard let application = applications.first else { return }
        guard applications.count == 1 else {
            fail("此路径运行了多个 Velune 实例。请从应用菜单逐一退出后重试。")
        }

        let pid = application.processIdentifier
        let path: String
        do { path = try LocalQuit.socketPath(pid: pid) }
        catch { fail("无法找到本机退出入口（\(error.localizedDescription)）。请从 Velune 菜单退出后重试。") }

        let exited = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: .main)
        exited.setEventHandler { exit(0) }
        exited.resume()
        withExtendedLifetime(exited) {
            let connection = NWConnection(to: .unix(path: path), using: .tcp)
            var delivered = false
            connection.stateUpdateHandler = { state in
                MainActor.assumeIsolated {
                    switch state {
                    case .ready:
                        delivered = true
                        print("正在请求 Velune 正常退出；如出现确认窗口，请在应用内处理。")
                        fflush(stdout)
                    case .waiting(let error), .failed(let error):
                        if application.isTerminated { exit(0) }
                        switch error {
                        case .posix(.ENOENT), .posix(.ECONNREFUSED):
                            fail("退出请求未送达：此实例没有可用的本机退出入口（旧版或尚未启动完成）。请从 Velune 菜单退出后重试。")
                        default:
                            fail("退出请求未送达：\(error.localizedDescription)。请从 Velune 菜单退出后重试。")
                        }
                    default:
                        break
                    }
                }
            }
            connection.receive(minimumIncompleteLength: LocalQuit.responseLimit,
                               maximumLength: LocalQuit.responseLimit) { data, _, _, error in
                if let data, !data.isEmpty { fail(String(decoding: data, as: UTF8.self)) }
                if let error { fail("读取 Velune 退出回执失败：\(error.localizedDescription)。请查看应用状态后重试。") }
                // A normal exit closes the socket. Wait for the process itself before installing.
            }
            connection.start(queue: .main)
            // After delivery the app answers every outcome (exit, refusal, cancelled confirmation),
            // so only an undelivered request needs a deadline.
            DispatchQueue.main.asyncAfter(deadline: .now() + 30) {
                if !delivered { fail("退出请求在 30 秒内未送达。若应用无响应，请恢复后从菜单退出再重试。") }
            }
            dispatchMain()
        }
    }
}
