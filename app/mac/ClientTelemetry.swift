import Foundation
import GRPC
import NIO
import NIOTransportServices
import OpenTelemetryApi
import OpenTelemetrySdk
import OpenTelemetryProtocolExporterGrpc
import OpenTelemetryProtocolExporterCommon
#if canImport(VeluneBindings)
import VeluneBindings
#endif

struct TelemetryClientError: LocalizedError {
    let errorDescription: String?
    init(_ detail: String) { errorDescription = detail }
}

final class ClientTelemetry: @unchecked Sendable {
    let binding: VeluneTelemetry
    private let transition = NSRecursiveLock()
    private let lock = NSLock()
    private var generation: NativeTelemetryGeneration?
    private var activationObserver: VeluneTelemetryStatusObserver?
    @TaskLocal static var parent: SpanContext?

    init(home: URL, platform: String, localLogs: Bool, developmentProfile: String? = nil, runID: String? = nil) throws {
        binding = try VeluneTelemetry.open(options: BindingTelemetryOptions(homeDirectory: home.path, platform: platform,
            version: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "development",
            developmentProfile: developmentProfile, runId: runID, localLogs: localLogs))
    }

    static func message(_ error: Error) -> String {
        guard case .Diagnostic(let detail, _, _, let id, _, _, _)? = error as? BindingError else {
            return error.localizedDescription
        }
        let message = L10n.diagnostic(detail)
        return id.isEmpty ? message : L10n.text("{0}（诊断编号：{1}）", message, id)
    }

    struct ActivationFailed: Error {
        let revision: UInt64
    }

    func start() throws {
        try transition.withLock {
            guard activationObserver == nil else { return }
            let state = try binding.snapshot()
            guard state.status != "stopped" else { throw TelemetryClientError(L10n.text("客户端已关闭")) }
            if state.configurationAvailable && state.status != "development_configuration_unavailable" && state.status != "awaiting_native" {
                do {
                    if state.preference == .on || (state.preference == .unset && state.developmentOverride) {
                        try commit(try binding.prepareSaved())
                    } else { try binding.confirmNative(revision: state.revision, active: true) }
                } catch {
                    // Never mark a newer configuration failed if it arrived during startup.
                    try? binding.confirmNative(revision: state.revision, active: false)
                }
            }
            observeActivations()
        }
    }

    private func observeActivations() {
        let observer = binding.observeStatus()
        activationObserver = observer
        let thread = Thread { [weak self] in
            while let state = try? observer.nextChange(), state.status != "stopped" {
                if state.status == "awaiting_native" { self?.activatePending(state.revision) }
            }
            self?.observerEnded(observer)
        }
        thread.name = "velune-telemetry-activation"
        thread.start()
    }

    private func observerEnded(_ observer: VeluneTelemetryStatusObserver) {
        transition.withLock {
            guard activationObserver === observer else { return }
            activationObserver = nil
            retireGeneration()
        }
    }

    private func activatePending(_ revision: UInt64) {
        transition.withLock {
            guard activationObserver != nil else { return }
            do {
                // A local save may have confirmed this notification while we waited for the lock.
                guard let candidate = try binding.pendingActivation(revision: revision) else { return }
                try? activate(candidate) { try candidate.profile.map { try NativeTelemetryTransport(profile: $0) } }
            } catch {
                retireGeneration()
                try? binding.confirmNative(revision: revision, active: false)
            }
        }
    }

    func save(revision: UInt64, preference: TelemetryPreference, profile: TelemetryProfile?) throws {
        try transition.withLock {
            try commit(try binding.prepare(expectedRevision: revision, preference: preference, profile: profile))
            if activationObserver == nil { observeActivations() }
        }
    }

    private func commit(_ candidate: TelemetryPreparation) throws {
        let prepared: NativeTelemetryTransport?
        do { prepared = try candidate.profile.map { try NativeTelemetryTransport(profile: $0) } }
        catch { try? binding.cancelPreparation(preparationId: candidate.id); throw error }
        do { _ = try binding.commit(preparationId: candidate.id) }
        catch { prepared?.revoke(); try? binding.cancelPreparation(preparationId: candidate.id); throw error }
        try activate(candidate) { prepared }
    }

    private func retireGeneration() {
        guard let old = lock.withLock({ let old = generation; generation = nil; return old }) else { return }
        // Stop accepting events and start closing the old channel immediately. Waiting for
        // network shutdown here would delay confirmation of the new settings on both devices.
        old.finish(flush: false)
    }

    private func activate(_ candidate: TelemetryPreparation, transport: () throws -> NativeTelemetryTransport?) throws {
        // Remote changes are already committed. Retire the old destination even if native setup fails.
        retireGeneration()
        var next: NativeTelemetryGeneration?
        do {
            next = try transport().map { NativeTelemetryGeneration(transport: $0, candidate: candidate, binding: binding) }
            try binding.confirmNative(revision: candidate.revision, active: true)
        } catch {
            next?.shutdown()
            try? binding.confirmNative(revision: candidate.revision, active: false)
            throw ActivationFailed(revision: candidate.revision)
        }
        lock.withLock { generation = next }
        operation(.activation) { _ in }
    }

    private func begin(_ operation: NativeOperation) -> NativeObservation? {
        guard let current = lock.withLock({ generation }) else { return nil }
        let builder = current.traces.get(instrumentationName: "velune.client.native").spanBuilder(spanName: operation.rawValue)
        if let parent = Self.parent { builder.setParent(parent) } else { builder.setNoParent() }
        let id = UUID().uuidString.lowercased()
        let span = builder.startSpan()
        span.setAttribute(key: "velune.operation", value: operation.rawValue)
        span.setAttribute(key: "velune.operation.id", value: id)
        return NativeObservation(generation: current, operation: operation, span: span, id: id)
    }
    func operation<T>(_ operation: NativeOperation, _ body: (TraceCarrier?) throws -> T) rethrows -> T {
        guard let observation = begin(operation) else { return try body(nil) }
        do {
            let result = try Self.$parent.withValue(observation.span.context) { try body(observation.carrier) }
            observation.complete(outcome: "success"); return result
        } catch { observation.complete(outcome: Self.outcome(error)); throw error }
    }
    func operation<T>(_ operation: NativeOperation, _ body: (TraceCarrier?) async throws -> T) async rethrows -> T {
        guard let observation = begin(operation) else { return try await body(nil) }
        do {
            let result = try await Self.$parent.withValue(observation.span.context) { try await body(observation.carrier) }
            observation.complete(outcome: "success"); return result
        } catch { observation.complete(outcome: Self.outcome(error)); throw error }
    }
    private static func outcome(_ error: Error) -> String {
        if error is CancellationError { return "cancelled" }
        if case .Diagnostic(_, _, _, _, _, .outcomeUnknown, _)? = error as? BindingError { return "unknown" }
        return "failure"
    }
    func recordQueueWait(_ elapsed: TimeInterval) {
        lock.withLock { generation }?.recordQueueWait(elapsed)
    }
    func shutdown() throws {
        try transition.withLock {
            activationObserver?.cancel()
            activationObserver = nil
            let old = lock.withLock { let old = generation; generation = nil; return old }
            if let old { old.finish(flush: (try? binding.snapshot().nativeActiveRevision) == old.revision) }
            try binding.shutdown()
        }
    }
    deinit {
        activationObserver?.cancel()
        if let old = generation {
            old.revoke()
            let binding = binding
            DispatchQueue.global(qos: .utility).async {
                try? binding.confirmNative(revision: old.revision, active: false)
                old.shutdown()
            }
        }
    }
}

private struct NativeObservation {
    let generation: NativeTelemetryGeneration
    let operation: NativeOperation
    let span: any Span
    let id: String
    let started = ProcessInfo.processInfo.systemUptime
    var carrier: TraceCarrier? {
        guard span.context.isValid else { return nil }
        var fields = [String: String]()
        W3CTraceContextPropagator().inject(spanContext: span.context, carrier: &fields, setter: CarrierSetter())
        return TraceCarrier(traceparent: fields["traceparent"] ?? "", tracestate: fields["tracestate"] ?? "")
    }
    func complete(outcome: String) { generation.complete(operation, id: id, span: span, elapsed: ProcessInfo.processInfo.systemUptime - started, outcome: outcome) }
}

private struct CarrierSetter: Setter {
    func set(carrier: inout [String: String], key: String, value: String) { carrier[key] = value }
}
enum NativeOperation: String {
    case activation = "telemetry.activated"
    case read = "ui.application.read", write = "ui.application.write"
    case configurationRead = "ui.configuration.read", configurationWrite = "ui.configuration.write"
    case conversationRead = "ui.conversation.read", conversationWrite = "ui.conversation.write"
    case send = "ui.turn.send", cancel = "ui.turn.cancel", compact = "ui.turn.compact", reply = "ui.interaction.reply"
    var quiet: Bool { self == .read || self == .conversationRead }
}

private final class NativeTelemetryTransport {
    let group: NIOTSEventLoopGroup
    let channel: ClientConnection
    let config: OtlpConfiguration
    private let lock = NSLock()
    private var closing: EventLoopFuture<Void>?
    init(profile: TelemetryProfile) throws {
        guard let url = URL(string: profile.endpoint), let host = url.host else { throw TelemetryClientError(L10n.text("遥测地址无效")) }
        let useTLS = url.scheme?.lowercased() == "https"
        group = NIOTSEventLoopGroup(loopCount: 1)
        channel = (useTLS ? ClientConnection.usingPlatformAppropriateTLS(for: group) : ClientConnection.insecure(group: group))
            .connect(host: host.trimmingCharacters(in: CharacterSet(charactersIn: "[]")), port: url.port ?? (useTLS ? 443 : 80))
        config = OtlpConfiguration(timeout: 3, compression: .none, headers: profile.headers.map { ($0.key, $0.value) })
    }
    @discardableResult
    func beginClose() -> EventLoopFuture<Void> {
        lock.withLock {
            if let closing { return closing }
            let future = channel.close()
            closing = future
            return future
        }
    }
    func revoke() { _ = try? beginClose().wait() }
    deinit { revoke(); group.shutdownGracefully { _ in } }
}

private final class NativeTelemetryGeneration {
    let revision: UInt64
    let traces: TracerProviderSdk
    private let logs: LoggerProviderSdk
    private let logProcessor: BatchLogRecordProcessor
    private let metrics: MeterProviderSdk
    private let transport: NativeTelemetryTransport
    private let sdkDiagnostics: NativeDropDiagnostics
    private let lock = NSLock()
    private var counter: any LongCounter
    private var duration: any DoubleHistogram
    private var queueWait: any DoubleHistogram
    private var stopped = false
    init(transport: NativeTelemetryTransport, candidate: TelemetryPreparation, binding: VeluneTelemetry) {
        self.transport = transport
        revision = candidate.revision
        sdkDiagnostics = NativeDropDiagnostics(binding: binding, revision: candidate.revision)
        let identity = candidate.identity
        var attributes: [String: AttributeValue] = ["velune.telemetry.schema.version": .string("2"), "service.name": .string(identity.serviceName), "service.version": .string(identity.version),
            "service.instance.id": .string(identity.instanceId), "velune.platform": .string(identity.platform), "deployment.environment.name": .string(identity.environment)]
        if let runID = identity.runId { attributes["velune.run.id"] = .string(runID) }
        let resource = Resource(attributes: attributes)
        let feedback = NativeExporterFeedback(binding: binding, revision: candidate.revision)
        traces = TracerProviderBuilder().with(resource: resource)
            .with(sampler: Samplers.parentBased(root: Samplers.traceIdRatio(ratio: candidate.profile?.sampleRatio ?? 1)))
            .add(spanProcessor: BatchSpanProcessor(spanExporter: ObservedSpanExporter(OtlpTraceExporter(channel: transport.channel, config: transport.config, envVarHeaders: nil), feedback), meterProvider: sdkDiagnostics.provider, scheduleDelay: 2, exportTimeout: 3, maxQueueSize: 512, maxExportBatchSize: 64)).build()
        logProcessor = BatchLogRecordProcessor(logRecordExporter: ObservedLogExporter(OtlpLogExporter(channel: transport.channel, config: transport.config, envVarHeaders: nil), feedback), scheduleDelay: 2, exportTimeout: 3, maxQueueSize: 512, maxExportBatchSize: 64)
        logs = LoggerProviderBuilder().with(resource: resource).with(processors: [logProcessor]).build()
        metrics = MeterProviderSdk.builder().setResource(resource: resource)
            .registerMetricReader(reader: PeriodicMetricReaderBuilder(exporter: ObservedMetricExporter(OtlpMetricExporter(channel: transport.channel, config: transport.config, envVarHeaders: nil), feedback)).setInterval(timeInterval: 10).build())
            .registerView(selector: InstrumentSelector.builder().setInstrument(name: "^velune\\.ui\\.operations$").build(), view: View.builder().build())
            .registerView(selector: InstrumentSelector.builder().setInstrument(name: "^velune\\.ui\\.(operation\\.duration|queue\\.wait)$").build(), view: View.builder().withAggregation(aggregation: ExplicitBucketHistogramAggregation(bucketBoundaries: [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0])).build()).build()
        let meter = metrics.get(name: "velune.client.native")
        counter = meter.counterBuilder(name: "velune.ui.operations").build()
        duration = meter.histogramBuilder(name: "velune.ui.operation.duration").setUnit("s").build()
        queueWait = meter.histogramBuilder(name: "velune.ui.queue.wait").setUnit("s").build()
    }
    func recordQueueWait(_ elapsed: TimeInterval) {
        lock.withLock { if !stopped { queueWait.record(value: elapsed, attributes: [:]) } }
    }
    func complete(_ operation: NativeOperation, id: String, span: any Span, elapsed: Double, outcome: String) {
        defer { span.end() }
        span.setAttribute(key: "velune.outcome", value: outcome)
        if outcome == "failure" { span.status = .error(description: ""); span.setAttribute(key: "error.type", value: "other") }
        lock.withLock {
            guard !stopped else { return }
            var attributes: [String: AttributeValue] = ["velune.operation": .string(operation.rawValue), "velune.outcome": .string(outcome)]
            if outcome == "failure" { attributes["error.type"] = .string("other") }
            counter.add(value: 1, attributes: attributes); duration.record(value: elapsed, attributes: attributes)
            if outcome != "success" || !operation.quiet {
                attributes["velune.operation.id"] = .string(id)
                attributes["velune.operation.duration"] = .double(elapsed)
                logs.get(instrumentationScopeName: "velune.client.native").logRecordBuilder().setEventName("velune.operation.completed").setBody(.string("Operation completed"))
                    .setSpanContext(span.context).setAttributes(attributes).setSeverity(outcome == "failure" ? .error : .info).emit()
            }
        }
    }
    func revoke() { lock.withLock { stopped = true }; transport.revoke() }
    func finish(flush: Bool) {
        lock.withLock { stopped = true }
        guard flush else {
            transport.beginClose()
            DispatchQueue.global(qos: .utility).async { self.shutdown() }
            return
        }
        let flushed = DispatchSemaphore(value: 0)
        DispatchQueue.global(qos: .utility).async {
            self.traces.forceFlush(timeout: 2)
            _ = self.logProcessor.forceFlush(explicitTimeout: 2)
            _ = self.metrics.forceFlush()
            flushed.signal()
            self.shutdown()
        }
        _ = flushed.wait(timeout: .now() + .seconds(2))
        transport.beginClose()
    }
    func shutdown() { revoke(); traces.shutdown(); _ = logProcessor.shutdown(explicitTimeout: 2); sdkDiagnostics.capture(); _ = sdkDiagnostics.provider.shutdown(); _ = metrics.shutdown() }
}

private final class NativeDropDiagnostics {
    let provider: MeterProviderSdk
    let reader = SdkMetricSnapshot()
    let binding: VeluneTelemetry
    let revision: UInt64
    init(binding: VeluneTelemetry, revision: UInt64) {
        self.binding = binding; self.revision = revision
        provider = MeterProviderSdk.builder().registerMetricReader(reader: reader)
            .registerView(selector: InstrumentSelector.builder().setInstrument(name: "^processedSpans$").build(), view: View.builder().build()).build()
    }
    func capture() {
        let count = reader.collect().filter { $0.instrumentationScopeInfo.name == "io.opentelemetry.sdk.trace" && $0.name == "processedSpans" }
            .flatMap { $0.data.points }.compactMap { $0 as? LongPointData }.filter { $0.attributes["dropped"] == .bool(true) }.reduce(0) { $0 + $1.value }
        if count > 0 { try? binding.reportNativeDrops(revision: revision, signal: "traces", count: UInt64(count)) }
    }
}
private final class SdkMetricSnapshot: MetricReader, @unchecked Sendable {
    private let lock = NSLock()
    private var producer: (any MetricProducer)?
    func register(registration: CollectionRegistration) { lock.withLock { producer = registration as? any MetricProducer } }
    func collect() -> [MetricData] { lock.withLock { producer }?.collectAllMetrics() ?? [] }
    func forceFlush() -> ExportResult { .success }
    func shutdown() -> ExportResult { lock.withLock { producer = nil }; return .success }
    func getAggregationTemporality(for instrument: InstrumentType) -> AggregationTemporality { .cumulative }
    func getDefaultAggregation(for instrument: InstrumentType) -> Aggregation { Aggregations.defaultAggregation() }
}

#if VELUNE_DEV_CHECKS
extension ClientTelemetry {
    func holdNativeTelemetryEventLoopForCheck() throws -> DispatchSemaphore {
        guard let eventLoop = lock.withLock({ generation?.eventLoopForCheck }) else { throw TelemetryClientError(L10n.text("遥测服务不可用")) }
        let entered = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        eventLoop.execute {
            entered.signal()
            release.wait()
        }
        guard entered.wait(timeout: .now() + .seconds(2)) == .success else {
            release.signal()
            throw TelemetryClientError(L10n.text("遥测服务不可用"))
        }
        return release
    }
}

extension NativeTelemetryGeneration {
    fileprivate var eventLoopForCheck: any EventLoop { transport.channel.eventLoop }
}
#endif
