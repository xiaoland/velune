using Microsoft.UI.Dispatching;

namespace Velune;

sealed record Problem(DateTimeOffset Time, string Source, string Device, string Detail, string Kind, string Code, string Phase, string OperationID, string? Key, RequestId? Request = null)
{
    public bool Ongoing => Key != null;

    public string Text => string.Join("\n", new[]
    {
        L10n.Text("{0}（{1}，{2}）", Source, Device, Time.ToLocalTime().ToString("yyyy-MM-dd HH:mm:ss")),
        L10n.Diagnostic(Detail),
        Kind.Length > 0 ? L10n.Text("类别：{value}", Kind) : "",
        Code.Length > 0 ? L10n.Text("代码：{value}", Code) : "",
        Phase.Length > 0 ? L10n.Text("阶段：{value}", Phase) : "",
        OperationID.Length > 0 ? L10n.Text("诊断编号：{value}", OperationID) : "",
        Request != null ? L10n.Text("请求编号：{value}", Request) : "",
    }.Where(line => line.Length > 0));
}

static class Problems
{
    const int Limit = 100;
    static readonly List<Problem> entries = [];
    static DispatcherQueue? queue;
    static Func<Device, string> name = device => device.IsLocal ? L10n.Text("本机") : device.PeerId;

    public static event Action? Changed;

    public static IReadOnlyList<Problem> Entries => entries;

    public static void Start(DispatcherQueue dispatcher, Func<Device, string> deviceName)
    {
        queue = dispatcher;
        name = deviceName;
    }

    public static void Report(string source, Exception failure, Device? device = null) =>
        OnThread(() => Add(Make(source, failure, device, null)));

    public static void Report(string source, Failure failure, Device device) =>
        OnThread(() => Add(Make(source, failure, device, null)));

    public static void Report(string source, string detail, Device? device = null) =>
        OnThread(() => Add(new Problem(DateTimeOffset.Now, source, name(device ?? Device.Local), detail, "", "", "", "", null)));

    public static void Failing(string key, string source, Exception failure, Device? device = null) =>
        OnThread(() =>
        {
            var problem = Make(source, failure, device, key);
            var at = entries.FindIndex(entry => entry.Key == key);
            if (at < 0)
            {
                Add(problem);
            }
            else if (entries[at] with { Time = problem.Time } != problem)
            {
                entries[at] = problem with { Time = entries[at].Time };
                Changed?.Invoke();
            }
        });

    public static void ReconcileList(Device device, Listing listing) => OnThread(() =>
    {
        var prefix = Key("history", device) + "|";
        var recovered = entries.Where(entry => entry.Key?.StartsWith(prefix, StringComparison.Ordinal) == true)
            .Select(entry => entry.Key!).ToHashSet();
        foreach (var issue in listing.HistoryFailures)
        {
            var failure = issue.Failure;
            var key = $"{prefix}{issue.Stage}|{issue.RuntimeId.Length}:{issue.RuntimeId}|{issue.ConversationId}";
            recovered.Remove(key);
            var runtime = listing.Configuration.Runtime(issue.RuntimeId)?.Name ?? issue.RuntimeId;
            var context = issue.ConversationId == null ? runtime : $"{runtime} · {issue.ConversationId}";
            var source = issue.UserFacing?.Title is { } title
                ? L10n.Text("{0}：{1}", L10n.Text(title.Template, title.Args), context)
                : context;
            SetObservation(key, source, failure, device);
        }
        foreach (var runtime in listing.Configuration.Runtimes)
        {
            var key = Key("executable", device, runtime.Id);
            if (listing.Configuration.ExecutableHealth?.GetValueOrDefault(runtime.Id) is not { } health) continue;
            if (VeluneBindingsMethods.ExecutableHealthFailure(health) is { } failure)
                SetObservation(key, L10n.Text("代理入口：{value}", runtime.Name), failure, device);
            else
                recovered.Add(key);
        }
        if (entries.RemoveAll(entry => entry.Key != null && recovered.Contains(entry.Key)) > 0) Changed?.Invoke();
    });

    static void SetObservation(string key, string source, Failure failure, Device device)
    {
        var problem = Make(source, failure, device, key);
        var at = entries.FindIndex(entry => entry.Key == key);
        if (at < 0) Add(problem);
        else if (entries[at] with { Time = problem.Time } != problem)
        {
            entries[at] = problem with { Time = entries[at].Time };
            Changed?.Invoke();
        }
    }

    public static void Recovered(string key) =>
        OnThread(() =>
        {
            if (entries.RemoveAll(entry => entry.Key == key) > 0)
            {
                Changed?.Invoke();
            }
        });

    public static void Remove(Problem problem)
    {
        if (entries.Remove(problem))
        {
            Changed?.Invoke();
        }
    }

    public static void Clear()
    {
        if (entries.Count > 0)
        {
            entries.Clear();
            Changed?.Invoke();
        }
    }

    public static string Key(string read, Device device, string what = "") => $"{read}|{device.PeerId}|{what}";

    static Problem Make(string source, Failure failure, Device device, string? key) =>
        new(DateTimeOffset.Now, source, name(device), failure.Message, failure.FailureClass.ToString(), failure.Code, failure.Phase, "", key);

    static Problem Make(string source, Exception failure, Device? shown, string? key)
    {
        var time = DateTimeOffset.Now;
        var device = shown ?? Device.Local;
        return failure switch
        {
            BindingException.Diagnostic diagnostic => new(time, source, name(device), diagnostic.detail, diagnostic.failureClass.ToString(), diagnostic.code, diagnostic.phase, diagnostic.operationId, key, diagnostic.requestId),
            BindingException binding => new(time, source, name(device), Core.Describe(binding), binding.GetType().Name, "", "", "", key),
            _ => new(time, source, name(device), failure.Message, failure.GetType().Name, "", "", "", key),
        };
    }

    static void Add(Problem problem)
    {
        entries.Insert(0, problem);
        if (entries.Count > Limit)
        {
            entries.RemoveRange(Limit, entries.Count - Limit);
        }
        Changed?.Invoke();
    }

    static void OnThread(Action work)
    {
        if (queue == null || queue.HasThreadAccess)
        {
            work();
        }
        else
        {
            queue.TryEnqueue(() => work());
        }
    }
}
