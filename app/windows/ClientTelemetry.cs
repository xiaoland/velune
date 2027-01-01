using System.Diagnostics;
using System.Diagnostics.Tracing;
using System.Diagnostics.Metrics;
using System.Threading;
using Microsoft.Extensions.Logging;
using OpenTelemetry;
using OpenTelemetry.Context.Propagation;
using OpenTelemetry.Exporter;
using OpenTelemetry.Logs;
using OpenTelemetry.Metrics;
using OpenTelemetry.Resources;
using OpenTelemetry.Trace;

namespace Velune;

enum NativeOperation { Activation, Read, Write, ConfigurationRead, ConfigurationWrite, ConversationRead, ConversationWrite, Send, Cancel, Compact, Reply }

sealed class ClientTelemetry
{
    public VeluneTelemetry Binding { get; }
    readonly object transition = new();
    Generation? current;
    VeluneTelemetryStatusObserver? activationObserver;

    public ClientTelemetry(string home)
    {
        Binding = VeluneTelemetry.Open(new BindingTelemetryOptions(home, "windows", "0.1 beta.1",
            Environment.GetEnvironmentVariable("VELUNE_TELEMETRY_PROFILE"), Environment.GetEnvironmentVariable("VELUNE_RUN_ID"), true));
    }
    public sealed class ActivationFailed(ulong revision) : Exception
    {
        public ulong Revision { get; } = revision;
    }

    public void Start()
    {
        lock (transition)
        {
            if (activationObserver != null) return;
            var state = Binding.Snapshot();
            if (state.Status == "stopped") return;
            if (state.ConfigurationAvailable && state.Status is not ("development_configuration_unavailable" or "awaiting_native"))
            {
                try
                {
                    if (state.Preference == TelemetryPreference.On || state.Preference == TelemetryPreference.Unset && state.DevelopmentOverride) Commit(Binding.PrepareSaved());
                    else Binding.ConfirmNative(state.Revision, true);
                }
                catch { ConfirmFailure(state.Revision); }
            }
            var observer = Binding.ObserveStatus();
            activationObserver = observer;
            new Thread(() => FollowActivations(observer)) { IsBackground = true, Name = "Velune telemetry activation" }.Start();
        }
    }

    void FollowActivations(VeluneTelemetryStatusObserver observer)
    {
        try
        {
            while (true)
            {
                var state = observer.NextChange();
                if (state.Status == "stopped") return;
                if (state.Status != "awaiting_native") continue;
                lock (transition)
                {
                    if (activationObserver != observer) return;
                    // Recheck inside the lock: a local save may already have confirmed this revision.
                    if (Binding.PendingActivation(state.Revision) is not { } candidate) continue;
                    try { Activate(candidate, () => candidate.Profile is { } profile ? new Transport(profile) : null); }
                    catch (ActivationFailed) { } // Reported to the owner. Keep listening for the next revision.
                }
            }
        }
        catch (BindingException) { }
        finally
        {
            lock (transition)
            {
                if (activationObserver == observer)
                {
                    activationObserver = null;
                    Interlocked.Exchange(ref current, null)?.Dispose();
                }
            }
            observer.Dispose();
        }
    }

    public void Save(ulong revision, TelemetryPreference preference, TelemetryProfile? profile)
    {
        lock (transition) Commit(Binding.Prepare(revision, preference, profile));
    }

    void Commit(TelemetryPreparation candidate)
    {
        Transport? prepared = null;
        try
        {
            prepared = candidate.Profile is { } profile ? new Transport(profile) : null;
            Binding.Commit(candidate.Id);
        }
        catch { prepared?.Revoke(); Binding.CancelPreparation(candidate.Id); throw; }
        Activate(candidate, () => prepared);
    }

    void ConfirmFailure(ulong revision)
    {
        try { Binding.ConfirmNative(revision, false); }
        catch (BindingException) { } // Already superseded or stopped.
    }

    void Activate(TelemetryPreparation candidate, Func<Transport?> prepare)
    {
        Generation? next = null;
        try
        {
            // Remote changes are committed before native setup, so retire the old destination first.
            Interlocked.Exchange(ref current, null)?.Dispose();
            if (prepare() is { } transport) next = new Generation(transport, candidate, Binding);
            Binding.ConfirmNative(candidate.Revision, true);
            Volatile.Write(ref current, next);
            Operation(NativeOperation.Activation, _ => Task.FromResult(true)).GetAwaiter().GetResult();
        }
        catch
        {
            Volatile.Write(ref current, null);
            next?.Dispose();
            ConfirmFailure(candidate.Revision);
            throw new ActivationFailed(candidate.Revision);
        }
    }

    public async Task<T> Operation<T>(NativeOperation category, Func<TraceCarrier?, Task<T>> body)
    {
        var generation = Volatile.Read(ref current);
        if (generation == null || generation.Transport.Closed) return await body(null);
        var operation = category switch
        {
            NativeOperation.Activation => "telemetry.activated",
            NativeOperation.Read => "ui.application.read", NativeOperation.Write => "ui.application.write",
            NativeOperation.ConfigurationRead => "ui.configuration.read", NativeOperation.ConfigurationWrite => "ui.configuration.write",
            NativeOperation.ConversationRead => "ui.conversation.read", NativeOperation.ConversationWrite => "ui.conversation.write",
            NativeOperation.Send => "ui.turn.send", NativeOperation.Cancel => "ui.turn.cancel",
            NativeOperation.Compact => "ui.turn.compact", NativeOperation.Reply => "ui.interaction.reply",
            _ => throw new ArgumentOutOfRangeException(nameof(category)),
        };
        var id = Guid.NewGuid().ToString("N");
        using var span = generation.Source.StartActivity(operation, ActivityKind.Internal);
        span?.SetTag("velune.operation", operation); span?.SetTag("velune.operation.id", id);
        TraceCarrier? carrier = null;
        var context = span?.Context ?? Activity.Current?.Context;
        if (context is { } propagationContext)
        {
            var fields = new Dictionary<string, string>();
            new TraceContextPropagator().Inject(new PropagationContext(propagationContext, default), fields, static (map, key, value) => map[key] = value);
            if (fields.TryGetValue("traceparent", out var parent)) carrier = new TraceCarrier(parent, fields.GetValueOrDefault("tracestate", ""));
        }
        var started = Stopwatch.GetTimestamp();
        var outcome = "success";
        try { return await body(carrier); }
        catch (BindingException.Diagnostic error) when (error.failureClass == FailureClass.OutcomeUnknown) { outcome = "unknown"; throw; }
        catch (OperationCanceledException) { outcome = "cancelled"; throw; }
        catch { outcome = "failure"; span?.SetStatus(ActivityStatusCode.Error); throw; }
        finally
        {
            span?.SetTag("velune.outcome", outcome);
            if (outcome == "failure") span?.SetTag("error.type", "other");
            if (!generation.Transport.Closed)
            {
                var tags = new TagList { { "velune.operation", operation }, { "velune.outcome", outcome } };
                if (outcome == "failure") tags.Add("error.type", "other");
                generation.Counter.Add(1, tags); generation.Duration.Record(Stopwatch.GetElapsedTime(started).TotalSeconds, tags);
                if (outcome != "success" || category is not (NativeOperation.Read or NativeOperation.ConversationRead))
                {
                    var fields = new List<KeyValuePair<string, object?>> {
                        new("velune.operation", operation), new("velune.outcome", outcome),
                        new("velune.operation.id", id), new("velune.operation.duration", Stopwatch.GetElapsedTime(started).TotalSeconds),
                        new("{OriginalFormat}", "Operation completed") };
                    if (outcome == "failure") fields.Add(new("error.type", "other"));
                    generation.Logger.Log(outcome == "failure" ? LogLevel.Error : LogLevel.Information,
                        new EventId(1, "velune.operation.completed"), fields, null, static (_, _) => "Operation completed");
                }
            }
        }
    }
    public void Shutdown()
    {
        lock (transition)
        {
            activationObserver?.Cancel();
            activationObserver = null;
            using (var previous = Interlocked.Exchange(ref current, null))
            {
                if (previous != null && Binding.Snapshot().NativeActiveRevision == previous.Revision) previous.Flush();
            }
            Binding.Shutdown();
        }
    }

    sealed class Transport
    {
        readonly object gate = new();
        public HttpClient Client { get; }
        volatile bool closed;
        public bool Closed => closed;
        readonly string endpoint;
        public Action<bool>? Feedback { get; set; }
        public Transport(TelemetryProfile profile)
        {
            endpoint = profile.Endpoint;
            Client = new HttpClient(new FeedbackHandler(this, new SocketsHttpHandler { AllowAutoRedirect = false, UseCookies = false })) { Timeout = TimeSpan.FromSeconds(3) };
            foreach (var (key, value) in profile.Headers)
                if (!Client.DefaultRequestHeaders.TryAddWithoutValidation(key, value)) throw new InvalidOperationException(L10n.Text("遥测认证 metadata 无效"));
        }
        public OtlpExporterOptions Options() => new() { Endpoint = new Uri(endpoint), Protocol = OtlpExportProtocol.Grpc, Headers = "", Compression = OtlpExportCompression.None, TimeoutMilliseconds = 3000, HttpClientFactory = () => Client };
        public void Revoke()
        {
            lock (gate)
            {
                if (Closed) return;
                closed = true; Client.CancelPendingRequests(); Client.Dispose();
            }
        }
        sealed class FeedbackHandler(Transport owner, HttpMessageHandler inner) : DelegatingHandler(inner)
        {
            protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
            {
                try
                {
                    var response = await base.SendAsync(request, cancellationToken).ConfigureAwait(false);
                    await response.Content.LoadIntoBufferAsync(32 * 1024, cancellationToken).ConfigureAwait(false);
                    var status = response.TrailingHeaders.TryGetValues("grpc-status", out var trailing) ? trailing.FirstOrDefault()
                        : response.Headers.TryGetValues("grpc-status", out var headers) ? headers.FirstOrDefault() : null;
                    owner.Feedback?.Invoke(response.IsSuccessStatusCode && status == "0");
                    return response;
                }
                catch { owner.Feedback?.Invoke(false); throw; }
            }
        }
    }
    sealed class Generation : IDisposable
    {
        public Transport Transport { get; }
        public ActivitySource Source { get; } = new("velune.client.native");
        readonly Meter meter = new("velune.client.native");
        readonly TracerProvider traces;
        readonly MeterProvider metrics;
        readonly BatchLogRecordExportProcessor logs;
        readonly ILoggerFactory loggers;
        public ILogger Logger { get; }
        public Counter<long> Counter { get; }
        public Histogram<double> Duration { get; }
        readonly VeluneTelemetry owner;
        public ulong Revision { get; }
        long completed;
        long failed;
        public Generation(Transport transport, TelemetryPreparation candidate, VeluneTelemetry binding)
        {
            Transport = transport; owner = binding; Revision = candidate.Revision;
            transport.Feedback = success =>
            {
                if (success) Interlocked.Increment(ref completed); else Interlocked.Increment(ref failed);
                try { binding.ReportNativeExport(candidate.Revision, new TelemetryExportHealth((ulong)Interlocked.Read(ref completed), (ulong)Interlocked.Read(ref failed), (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(), success ? "rpc_completed" : "transport_error", null)); }
                catch (BindingException) { }
                catch (ObjectDisposedException) { }
            };
            var identity = candidate.Identity;
            var attributes = new Dictionary<string, object> { ["velune.telemetry.schema.version"] = "2", ["service.name"] = identity.ServiceName, ["service.version"] = identity.Version,
                ["service.instance.id"] = identity.InstanceId, ["velune.platform"] = identity.Platform, ["deployment.environment.name"] = identity.Environment };
            if (identity.RunId != null) attributes["velune.run.id"] = identity.RunId;
            var resource = ResourceBuilder.CreateEmpty().AddAttributes(attributes);
            try
            {
            traces = Sdk.CreateTracerProviderBuilder().SetResourceBuilder(resource).AddSource("velune.client.native")
                .SetSampler(new ParentBasedSampler(new TraceIdRatioBasedSampler(candidate.Profile?.SampleRatio ?? 1)))
                .AddProcessor(new BatchActivityExportProcessor(new OtlpTraceExporter(transport.Options()), maxQueueSize: 512, scheduledDelayMilliseconds: 2000, exporterTimeoutMilliseconds: 3000, maxExportBatchSize: 64)).Build();
            metrics = Sdk.CreateMeterProviderBuilder().SetResourceBuilder(resource).AddMeter("velune.client.native")
                .AddView("velune.ui.operation.duration", new ExplicitBucketHistogramConfiguration { Boundaries = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0] })
                .AddReader(new PeriodicExportingMetricReader(new OtlpMetricExporter(transport.Options()), exportIntervalMilliseconds: 10000, exportTimeoutMilliseconds: 3000)).Build();
            logs = new BatchLogRecordExportProcessor(new OtlpLogExporter(transport.Options()), maxQueueSize: 512, scheduledDelayMilliseconds: 2000, exporterTimeoutMilliseconds: 3000, maxExportBatchSize: 64);
            loggers = LoggerFactory.Create(builder => builder.AddOpenTelemetry(options => options.SetResourceBuilder(resource).AddProcessor(logs)));
            Logger = loggers.CreateLogger("velune.client.native");
            Counter = meter.CreateCounter<long>("velune.ui.operations"); Duration = meter.CreateHistogram<double>("velune.ui.operation.duration", "s");
            }
            catch
            {
                transport.Revoke(); loggers?.Dispose(); logs?.Dispose(); metrics?.Dispose(); traces?.Dispose(); meter.Dispose(); Source.Dispose();
                throw;
            }
        }
        public void Flush() { traces.ForceFlush(3000); logs.ForceFlush(3000); metrics.ForceFlush(3000); }
        public void Dispose()
        {
            Transport.Revoke(); Source.Dispose(); meter.Dispose();
            using (SdkDropListener.Observe(owner, Revision)) { traces.Dispose(); loggers.Dispose(); }
            metrics.Dispose();
        }
    }
    sealed class SdkDropListener : EventListener
    {
        static readonly SdkDropListener listener = new();
        [ThreadStatic] static Action<string, ulong>? report;
        public static IDisposable Observe(VeluneTelemetry owner, ulong revision)
        {
            GC.KeepAlive(listener);
            var previous = report;
            report = (signal, count) => { try { owner.ReportNativeDrops(revision, signal, count); } catch (Exception) { } };
            return new Scope(previous);
        }
        sealed class Scope(Action<string, ulong>? previous) : IDisposable { public void Dispose() => report = previous; }
        protected override void OnEventSourceCreated(EventSource source)
        {
            if (source.Name == "OpenTelemetry-Sdk") EnableEvents(source, EventLevel.Warning);
        }
        protected override void OnEventWritten(EventWrittenEventArgs data)
        {
            if (report == null || data.EventId != 32 || data.Payload?.Count != 3 || data.Payload[2] is not long count || count <= 0) return;
            var signal = (data.Payload[0] as string, data.Payload[1] as string) switch
            {
                ("BatchActivityExportProcessor", "OtlpTraceExporter") => "traces",
                ("BatchLogRecordExportProcessor", "OtlpLogExporter") => "logs",
                _ => null,
            };
            if (signal != null) report(signal, (ulong)count);
        }
    }

}
