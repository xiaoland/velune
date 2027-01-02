#if VELUNE_DEV_CHECKS
import Foundation
import VeluneBindings

@MainActor func telemetryShutdownChecks() -> Never {
    func fail(_ reason: String) -> Never {
        FileHandle.standardError.write(Data("FAIL telemetry shutdown: \(reason)\n".utf8))
        exit(1)
    }
    guard let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"],
          let resources = Bundle.main.resourceURL else { fail("missing isolated check directory or resources") }
    do {
        let directory = URL(fileURLWithPath: output, isDirectory: true).appendingPathComponent("telemetry-shutdown")
        let transport = Transport(stateDirectory: directory, resourcesDirectory: resources)
        try transport.prepareForLaunch()
        MacNativePersistenceGate.open()
        let store = DeviceStore(transport: transport)
        let layout = ConversationWindowModel(application: store, kind: .workspace).savedLayout
        let windowID = UUID().uuidString
        store.windowWorkspaceJournal.save(layout, id: windowID)
        let telemetry = try transport.telemetryCoordinator()
        let profile = TelemetryProfile(endpoint: "http://127.0.0.1:1", headers: [:], sampleRatio: 1)
        try telemetry.save(revision: telemetry.binding.snapshot().revision, preference: .on, profile: profile)

        // Simulate writes by the Rust owner with no diagnostics view open.
        func commit(_ profile: TelemetryProfile?) throws -> UInt64 {
            let candidate = try telemetry.binding.prepare(expectedRevision: telemetry.binding.snapshot().revision,
                                                          preference: profile == nil ? .off : .on, profile: profile)
            return try telemetry.binding.commit(preparationId: candidate.id)
        }
        func hasNativeTrace() -> Bool { telemetry.operation(.read) { $0 != nil } }
        func waitFor(_ reason: String, _ ready: () throws -> Bool) throws {
            let deadline = ProcessInfo.processInfo.systemUptime + 5
            while try !ready() {
                guard ProcessInfo.processInfo.systemUptime < deadline else { fail(reason) }
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
        }
        guard hasNativeTrace() else { fail("local save did not start native tracing") }
        let disabled: UInt64
        do {
            let resume = try telemetry.holdNativeTelemetryEventLoopForCheck()
            defer { resume.signal() }
            _ = try commit(TelemetryProfile(endpoint: "http://127.0.0.1:2", headers: [:], sampleRatio: 1))
            try waitFor("external change did not retire the old exporter") { !hasNativeTrace() }
            // The first activation is waiting for the old channel to close. Supersede it.
            disabled = try commit(nil)
        }
        try waitFor("newer disable did not take effect") {
            let state = try telemetry.binding.snapshot()
            return state.revision == disabled && state.status == "disabled" && state.nativeAppliedRevision == disabled
                && state.nativeActiveRevision == nil && state.rustActiveRevision == nil && !hasNativeTrace()
        }
        let enabled = try commit(profile)
        try waitFor("external enable did not start native and Rust tracing at the saved revision") {
            let state = try telemetry.binding.snapshot()
            return state.revision == enabled && state.nativeActiveRevision == enabled
                && state.rustActiveRevision == enabled && hasNativeTrace()
        }
        do {
            try telemetry.save(revision: disabled, preference: .off, profile: nil)
            fail("a stale local edit overwrote the external change")
        } catch BindingError.Diagnostic(_, "telemetry_revision_conflict", "telemetry_config", _, _, .stale, _) {}
        guard hasNativeTrace(), try telemetry.binding.snapshot().revision == enabled else { fail("stale edit retired the active exporter") }
        print("PASS external telemetry writes disabled and restarted both exporters despite a superseded activation and stale local edit")
        let release = try telemetry.holdNativeTelemetryEventLoopForCheck()
        func work() -> ProblemWork { problemWorkForCheck(transport) }
        func drainProblems() throws {
            var done = false
            store.problemLog.afterPendingWrites { done = true }
            try waitFor("problem journal did not drain") { done }
        }
        store.recordProblem(TransportError.rejected("synthetic read failure"), source: "shutdown check", activityKey: "test:shutdown", work: work())
        try drainProblems()
        guard let resolvedID = store.problems.first(where: { $0.detail == "synthetic read failure" })?.id else { fail("failure was not published") }
        store.clearActivityProblem("test:shutdown", work: work())
        store.recordProblem(TransportError.rejected("synthetic dismissed failure"), source: "shutdown check", presentWindow: false, work: work())
        try drainProblems()
        guard let dismissed = store.problems.first(where: { $0.detail == "synthetic dismissed failure" }) else { fail("failure was not published") }
        store.problemLog.clearProblem(dismissed)
        let started = ProcessInfo.processInfo.systemUptime
        let deadline = started + 7
        transport.telemetryShutdownFailureForCheck = .rejected("synthetic telemetry cleanup timeout")
        var closed: Result<ShutdownReceipt, Error>?
        store.shutdown { closed = $0 }
        while closed == nil && ProcessInfo.processInfo.systemUptime < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        release.signal()
        guard let closed else { fail("application close did not complete while the native event loop was held") }
        let receipt = try closed.get()
        guard receipt.telemetryFailure != nil else { fail("cleanup failure must remain visible on a completed shutdown") }
        guard try transport.shutdownImpact() == nil else { fail("cleanup failure must not retain an active core") }
        print("PASS telemetry cleanup failure preserves the closed core and allows termination")
        guard try telemetry.binding.snapshot().status == "stopped" else { fail("telemetry owner did not stop") }
        let snapshot = directory.appendingPathComponent("mac-window-workspaces/\(windowID).json")
        guard try SavedWindowLayout.decodeSaved(Data(contentsOf: snapshot)) == layout else { fail("workspace recovery point did not persist") }
        // The original binding's local writer is closed. A new owner must be able
        // to read the committed journal from the same directory after shutdown.
        let problems = try problemWorkerResultForCheck {
            let reopened = try ClientTelemetry(home: directory, platform: "macos", localLogs: true)
            defer { try? reopened.shutdown() }
            return try reopened.binding.problemRecords(scope: directory.path).records
        }
        guard problems.contains(where: { $0.id == resolvedID && $0.status == .recovered }),
              !problems.contains(where: { $0.id == dismissed.id }) else {
            fail("problem resolution and dismissal did not persist before shutdown completed")
        }
        let elapsed = String(format: "%.2f", ProcessInfo.processInfo.systemUptime - started)
        print("PASS application closed and workspace plus problem changes persisted in \(elapsed)s while the native telemetry event loop was held")
        exit(0)
    } catch { fail(ClientTelemetry.message(error)) }
}
#endif
