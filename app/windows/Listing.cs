namespace Velune;

sealed record Configuration(
    IReadOnlyList<RuntimeInstance> Runtimes,
    IReadOnlyList<RuntimeTypeDescriptor> Types,
    Dictionary<string, WorkingDirectoryProject[]> DirectoryProjects,
    HarnessCatalog Catalog)
{
    public static readonly Configuration Empty = new([], [], [], HarnessCatalog.Empty);

    public IReadOnlyDictionary<string, HarnessExecutableHealth>? ExecutableHealth { get; init; }

    public IReadOnlyList<GatewaySummary> Gateways { get; init; } = [];

    public OutlinePresentation Outline { get; init; } = OutlinePresentation.Popover;
    public LinkedConversationOpening LinkedOpening { get; init; } = LinkedConversationOpening.CurrentTab;
    public UsageDisplay Usage { get; init; } = UsageDisplay.Used;
    public UsageDisplay ContextUsage { get; init; } = UsageDisplay.Used;
    public IReadOnlyList<StatusLineItem> StatusLine { get; init; } = new[] { StatusLineItem.ContextUsage };

    public bool SameRuntimes(IReadOnlyList<RuntimeInstance> runtimes) =>
        Runtimes.Count == runtimes.Count && Runtimes.Zip(runtimes, (left, right) =>
            left.Id == right.Id && left.Name == right.Name && left.TypeId == right.TypeId &&
            left.GatewayId == right.GatewayId && left.Enabled == right.Enabled &&
            left.Settings.Count == right.Settings.Count &&
            left.Settings.All(pair => right.Settings.TryGetValue(pair.Key, out var value) && value == pair.Value)).All(same => same);

    public RuntimeInstance? Runtime(string id) => Runtimes.FirstOrDefault(runtime => runtime.Id == id);

    public RuntimeTypeDescriptor? RuntimeType(string runtimeId) =>
        Runtime(runtimeId) is { } runtime ? Types.FirstOrDefault(type => type.Id == runtime.TypeId) : null;

    public ProviderSummary[] Providers(string runtimeId) =>
        Runtime(runtimeId) is { } runtime ? Gateways.FirstOrDefault(gateway => gateway.Id == runtime.GatewayId)?.Providers ?? [] : [];
}

sealed class Listing
{
    public static readonly Listing Loading = new() { Loaded = false };

    public List<ListedConversation> Conversations { get; private init; } = [];
    public ConversationGroup[] Groups { get; set; } = [];
    public ConversationBrowserPreferences? Preferences { get; set; }
    public ConversationProject[] Projects { get; private init; } = [];
    public bool ShowsArchived { get; private init; }
    public Configuration Configuration { get; private init; } = Configuration.Empty;
    public Dictionary<string, ConversationActivityFact> Active { get; private init; } = [];
    public bool Loaded { get; private init; } = true;
    public bool ReadFailed { get; private init; }
    public HistoryFailure[] HistoryFailures { get; private init; } = [];

    public static HarnessCatalog ReadCatalog(VeluneApplication app, Device device)
    {
        var key = Problems.Key("harness-catalog", device);
        try
        {
            var catalog = HarnessCatalog.Read(app);
            Problems.Recovered(key);
            return catalog;
        }
        catch (BindingException failure)
        {
            Problems.Failing(key, L10n.Text("读取代理与运行环境"), failure, device);
            return HarnessCatalog.Empty;
        }
    }

    public static Listing From(ConfigurationSnapshot list, ConversationActivityFact[] active, HarnessCatalog catalog)
    {
        return new Listing
        {
            Conversations = [.. list.Conversations.Where(listed => listed.Archived == list.ShowsArchived && listed.Conversation.ParentConversationId == null)],
            Projects = list.ConversationProjects,
            ShowsArchived = list.ShowsArchived,
            HistoryFailures = list.HistoryFailures,
            Groups = list.ConversationGroups,
            Preferences = list.ConversationBrowserPreferences,
            Configuration = new Configuration(catalog.Instances().Where(runtime => runtime.Enabled).ToArray(),
                catalog.Types, list.WorkingDirectoryProjects, catalog)
            {
                Outline = list.OutlinePresentation,
                LinkedOpening = list.LinkedConversationOpening,
                Usage = list.UsageDisplay,
                ContextUsage = list.ContextUsageDisplay,
                StatusLine = list.StatusLine,
                Gateways = list.Gateways,
                ExecutableHealth = list.HarnessExecutableHealth,
            },
            Active = active.ToDictionary(conversation => conversation.ConversationId),
        };
    }

    public Listing Failed() => new()
    {
        Conversations = Conversations,
        Groups = Groups,
        Preferences = Preferences,
        Projects = Projects,
        ShowsArchived = ShowsArchived,
        Configuration = Configuration,
        Active = Active,
        ReadFailed = true,
        HistoryFailures = HistoryFailures,
    };

    public static string GroupID(ConversationGroupKey? key) => key switch
    {
        ConversationGroupKey.Pinned => "pinned",
        ConversationGroupKey.Runtime runtime => "runtime:" + runtime.RuntimeId,
        ConversationGroupKey.Project project => "project:" + project.Path,
        ConversationGroupKey.Status status => "status:" + status.StatusValue,
        _ => "all",
    };

    public string GroupTitle(ConversationGroup group) => group.Key switch
    {
        ConversationGroupKey.Pinned => L10n.Text("置顶"),
        ConversationGroupKey.Runtime runtime => Configuration.Runtime(runtime.RuntimeId)?.Name ?? L10n.Text("代理"),
        ConversationGroupKey.Project when group.Name != null => group.Name,
        ConversationGroupKey.Project { Path: { } path } => LastPart(path),
        ConversationGroupKey.Project => L10n.Text("无项目"),
        ConversationGroupKey.Status status => status.StatusValue switch
        {
            ConversationStatusGroup.Attention => L10n.Text("需处理"),
            ConversationStatusGroup.Running => L10n.Text("进行中"),
            ConversationStatusGroup.Review => L10n.Text("待验收"),
            ConversationStatusGroup.Idle => L10n.Text("已读"),
            _ => L10n.Text("会话"),
        },
        _ => L10n.Text("会话"),
    };

    public static string LastPart(string path)
    {
        var trimmed = path.Replace('\\', '/').TrimEnd('/');
        var slash = trimmed.LastIndexOf('/');
        return slash < 0 ? trimmed : trimmed[(slash + 1)..];
    }
}
