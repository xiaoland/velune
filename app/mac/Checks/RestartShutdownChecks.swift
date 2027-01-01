#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor func restartShutdownChecks() -> Never {
    struct Failure: LocalizedError {
        let detail: String
        var errorDescription: String? { detail }
    }

    func require(_ condition: @autoclosure () throws -> Bool, _ detail: String) throws {
        guard try condition() else { throw Failure(detail: detail) }
    }

    func wait(_ detail: String, until ready: () throws -> Bool) throws {
        let deadline = ProcessInfo.processInfo.systemUptime + 10
        while try !ready() {
            try require(ProcessInfo.processInfo.systemUptime < deadline, detail)
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
    }

    func impact(stopping: UInt32 = 0, resumable: UInt32 = 0, lost: UInt32 = 0, detaching: UInt32 = 0,
                queued: UInt32 = 0, pending: UInt32 = 0, work: [ShutdownWork] = []) -> ShutdownImpact {
        ShutdownImpact(affectedWork: work, stoppingWorkCount: stopping, resumableStoppingWorkCount: resumable,
                       nonRestorableStoppingQueuedMessageCount: lost, stoppingQueuedMessageCount: lost, detachingWorkCount: detaching,
                       detachingQueuedMessageCount: queued, detachingPendingInteractionCount: pending)
    }

    func checkConfirmation(_ impact: ShutdownImpact, actions: [TerminationConfirmation.Action], details: [String]) throws {
        guard let plan = TerminationConfirmation(impact: impact, unsaved: []) else { throw Failure(detail: "缺少退出确认") }
        try require(plan.actions == actions, "退出选择不匹配")
        for expected in details {
            try require(plan.detail.contains(expected), "退出影响文案缺少「\(expected)」\n\(plan.detail)")
        }
        try require(impact.affectedWork.allSatisfy { !plan.detail.contains($0.id) }, "退出确认显示了内部 ID")
    }

    func inspect(_ store: DeviceStore) throws -> ShutdownImpact {
        var result: Result<ShutdownImpact?, Error>?
        store.shutdownImpact { result = $0 }
        try wait("读取退出影响超时") { result != nil }
        guard let actual = try result?.get() else { throw Failure(detail: "未查询到本机 owner 的退出影响") }
        return actual
    }

    func close(_ store: DeviceStore, mode: ShutdownMode) throws {
        var finished: Result<ShutdownReceipt, Error>?
        store.shutdown(mode: mode) { finished = $0 }
        try wait("DeviceStore 关闭超时") { finished != nil }
        _ = try finished?.get()
    }

    do {
        let application = NSApplication.shared
        try require(application.activationPolicy() == .prohibited || application.setActivationPolicy(.prohibited),
                    "无法禁止专项检查激活应用")
        try require(TerminationConfirmation(impact: impact(), unsaved: []) == nil, "空闲退出无需弹窗")
        try require(TerminationConfirmation(impact: impact(detaching: 1), unsaved: []) == nil, "独立远端工作无待处理内容")
        let protected = ShutdownWork(kind: .pendingOperation, id: "fixture:protected", title: "合成回执")
        try require(TerminationConfirmation(impact: impact(stopping: 1, work: [protected]), unsaved: []) == nil,
                    "只需安全完成的回执没有需要确认的损失")
        let unsaved = TerminationConfirmation(impact: nil, unsaved: ["合成定时任务"])
        let notice = TerminationConfirmation(waitingFor: impact(stopping: 1, work: [protected]))
        try require(notice.actions == [.cancelQuit] && notice.detail.contains("合成回执") && notice.detail.contains("自动退出"),
                    "等待受保护操作的提示只能取消退出，并说明在等什么、完成后会自动退出（\(notice.actions)：\(notice.detail)）")
        try require(unsaved?.actions == [.cancel, .stop] && unsaved?.detail.contains("合成定时任务") == true,
                    "只有未保存的修改时，应说明退出的损失，并默认让用户返回编辑")
        let queuedWork = ShutdownWork(kind: .queuedInput, id: "fixture:queue", title: "合成会话")
        let unnamedWork = ShutdownWork(kind: .interaction, id: "fixture:interaction", title: nil)
        try checkConfirmation(impact(lost: 1, work: [queuedWork, unnamedWork]), actions: [.wait, .cancel, .stop],
                              details: ["1 条本机排队消息", "合成会话", "等待回复的请求"])
        let namedWork = (1...4).map { ShutdownWork(kind: .turn, id: "fixture:turn:\($0)", title: "合成轮次 \($0)") }
        try checkConfirmation(impact(stopping: 4, resumable: 1, lost: 4, detaching: 2, queued: 5, pending: 6, work: namedWork),
                              actions: [.wait, .cancel, .stop, .restart],
                              details: ["4 项本机工作", "恢复其中 1 项", "4 条排队消息在重开后无法恢复",
                                        "2 项远端工作会继续运行", "5 条排队消息", "6 项等待回复的请求",
                                        "合成轮次 1"])
        try checkConfirmation(impact(stopping: 1, lost: 2), actions: [.wait, .cancel, .stop],
                              details: ["1 项本机工作", "2 条本机排队消息"])
        // A paired device's pending approval is cut off by quitting; the core does not resume it on reopen.
        let remoteOnly = TerminationConfirmation(impact: impact(detaching: 1, pending: 2), unsaved: [])
        try require(remoteOnly?.actions == [.wait, .cancel, .stop] && remoteOnly?.detail.contains("2 项等待回复的请求") == true
                    && remoteOnly?.detail.contains("断开") == true && remoteOnly?.detail.contains("重新打开") == true,
                    "配对设备上有未决请求时，退出前必须确认，并说明请求会被断开、何时可继续处理（实际：\(remoteOnly?.actions.map(\.title) ?? [])）")
        try require(TerminationConfirmation(impact: impact(detaching: 1), unsaved: []) == nil,
                    "只有会继续运行的远端工作、没有未决请求时，不需要确认")
        // Work the user already chose to wait for must not ask again when it changes shape.
        let sameWork = { (kind: ShutdownWorkKind, id: String) in
            TerminationCoordinator.Impact(runtime: impact(stopping: 1, work: [ShutdownWork(kind: kind, id: id, title: "合成会话")]), unsaved: [])
        }
        let approved = sameWork(.pendingOperation, "fixture:session")
        try require(!sameWork(.turn, "fixture:session").hasNewLoss(comparedTo: approved, resuming: false),
                    "用户已选择等待的受保护回执变成同一会话的轮次后，不应被当作新的损失再次确认")
        try require(sameWork(.turn, "fixture:other").hasNewLoss(comparedTo: approved, resuming: false),
                    "另一个会话的轮次是新的损失，必须重新确认")
        func background(_ terminals: UInt32) -> TerminationCoordinator.Impact {
            let context = ShutdownSession(runtimeName: "Codex", detaches: false, resumable: false,
                                          turnSource: nil, terminalCount: terminals)
            let work = ShutdownWork(session: context, kind: .backgroundTask, id: "fixture:session", title: "合成会话")
            return .init(runtime: impact(stopping: 1, work: [work]), unsaved: [])
        }
        let baseline = TerminationAlert.makeAlert(TerminationConfirmation(
            title: "退出 Velune？", detail: "退出将停止 3 项本机工作。", actions: [.wait, .cancel, .stop]))
        let compact = TerminationAlert.makeAlert(TerminationConfirmation(impact: background(2).runtime, unsaved: [])!)
        baseline.layout()
        compact.layout()
        try require(compact.window.frame.width == baseline.window.frame.width, "清单不能把标准退出弹窗撑宽")
        try require(background(2).hasNewLoss(comparedTo: background(1), resuming: false),
                    "确认期间同一会话新增后台终端，应重新确认")
        try require(!background(1).hasNewLoss(comparedTo: background(2), resuming: false),
                    "后台终端减少时，无需重复确认")
        try checkConfirmation(impact(detaching: 1, queued: 1, pending: 2), actions: [.wait, .cancel, .stop],
                              details: ["1 项远端工作会继续运行", "2 项等待回复的请求"])
        print("PASS restart shutdown choices and named consequences")

        let context = try MacExecutionContext.application()
        guard let checkPath = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"],
              let resources = Bundle.main.resourceURL, let harnessHome = context.harnessUserHome else {
            throw Failure(detail: "缺少私有检查目录或运行时资源")
        }
        let fixture = URL(fileURLWithPath: checkPath, isDirectory: true).standardizedFileURL.resolvingSymlinksInPath()
        let directory = context.stateDirectory.resolvingSymlinksInPath()
        try require(MacExecutionContext.isWithin(directory, directory: fixture) && directory != fixture,
                    "VELUNE_HOME 必须位于本次合成目录下")
        let codex = fixture.appendingPathComponent("codex")
        let agent = fixture.appendingPathComponent("codex-agent", isDirectory: true)
        try require(FileManager.default.isExecutableFile(atPath: codex.path), "缺少合成 Codex 可执行文件")
        try FileManager.default.createDirectory(at: agent, withIntermediateDirectories: true)

        let transport = Transport(stateDirectory: directory, resourcesDirectory: resources)
        try transport.prepareForLaunch()
        let store = DeviceStore(transport: transport)
        try require(try inspect(store) == impact(), "新 owner 应为空闲")
        _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: "codex", name: "Synthetic Codex",
            typeId: .codex166, gatewayId: "default",
            settings: ["binary": codex.path, "agentDir": agent.path, "nodeBinary": "/bin/sh"]),
            execution: RuntimeExecution(transport: .local, home: .existing(path: harnessHome.path), remoteResourcesDirectory: nil))
        let sent = try transport.createAndSend(TurnSubmission(runtimeID: "codex", selection: nil,
            turn: ComposedTurn(text: "original turn", effort: nil, permissionMode: nil, attachments: [])), in: .directory(fixture.path), onCreated: { _, _ in })
        guard let id = sent.snapshot?.conversation.id else { throw Failure(detail: "合成轮次未返回会话标识") }

        try wait("合成轮次未进入可恢复状态") { try transport.shutdownImpact()?.resumableStoppingWorkCount == 1 }
        let actual = try inspect(store)
        try require(actual.stoppingWorkCount == 1 && actual.resumableStoppingWorkCount == 1
                    && actual.affectedWork.contains(where: { $0.kind == .turn && $0.id == id }),
                    "Swift 未收到 Core 的退出影响和轮次标识")
        try require(TerminationConfirmation(impact: actual, unsaved: [])?.actions.contains(.restart) == true,
                    "可恢复的轮次应提供重开恢复选项")
        try close(store, mode: .stoppingWorkForRestart)

        let ledger = directory.appendingPathComponent("restart-resume-turns.json")
        let payload = try JSONSerialization.jsonObject(with: Data(contentsOf: ledger)) as? [String: Any]
        let turns = payload?["turns"] as? [[String: Any]]
        try require(turns?.count == 1 && turns?.first?["nativeConversationId"] as? String == id,
                    "重启关闭未写入原轮次的账本")

        let reopened = Transport(stateDirectory: directory, resourcesDirectory: resources)
        try reopened.prepareForLaunch()
        let wire = fixture.appendingPathComponent("codex-wire")
        try wait("重开后未派发合成 Codex 续跑") {
            let events = try String(contentsOf: wire, encoding: .utf8).split(separator: "\n")
            return events.contains { event in
                let record = try? JSONSerialization.jsonObject(with: Data(event.utf8)) as? [String: Any]
                return record?["kind"] as? String == "turn" && record?["text"] as? String == ""
            }
        }
        try require(!FileManager.default.fileExists(atPath: ledger.path), "续跑前必须消费账本")
        try close(DeviceStore(transport: reopened), mode: .stoppingWork)
        try require(!application.isActive && !application.windows.contains(where: \.isVisible),
                    "专项检查出现了可见窗口或应用激活")
        print("PASS restart shutdown through DeviceStore, Transport and UniFFI; same home reopened and resumed once")
        exit(0)
    } catch {
        FileHandle.standardError.write(Data("FAIL restart shutdown: \(error.localizedDescription)\n".utf8))
        exit(1)
    }
}
#endif
