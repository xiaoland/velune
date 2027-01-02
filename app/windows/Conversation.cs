namespace Velune;

sealed record Target
{
    public string RuntimeID { get; init; }
    public string ConversationID { get; }
    public string Title { get; init; }
    public Guid? DraftId { get; }
    public string? Project { get; init; }
    public string? DraftDirectory { get; init; }
    public string? DraftDirectoryEnvironment { get; init; }
    public string? DraftDirectoryRuntime { get; init; }
    public bool Unsent => DraftId.HasValue;
    public string ComposerIdentity => DraftId is { } draft
        ? VeluneApplicationApiMethods.DraftConversationId(draft.ToString())
        : ConversationID;

    public Target(string runtimeID, string conversationID, string title)
        : this(runtimeID, conversationID, title, null)
    {
        ArgumentException.ThrowIfNullOrEmpty(conversationID);
    }

    Target(string runtimeID, string conversationID, string title, Guid? draftId)
    {
        RuntimeID = runtimeID;
        ConversationID = conversationID;
        Title = title;
        DraftId = draftId;
    }

    public static Target Draft(string runtimeID = "", Guid? restored = null) =>
        new(runtimeID, "", "", restored ?? Guid.NewGuid());

    public TabState Save(string title) => new(RuntimeID, ConversationID, title, DraftId, Project, DraftDirectory, DraftDirectoryEnvironment, DraftDirectoryRuntime);
}

sealed record Catalog(RuntimeModel[] Models, bool Loading, string Failure, RuntimeModelCatalog? Observation = null)
{
    public static readonly Catalog Reading = new([], true, "");
}

sealed partial class Conversation
{
    readonly Core core;
    public Device Device { get; }
    public Target Target { get; private set; }
    public Configuration Configuration
    {
        get => configuration;
        set
        {
            var previous = configuration;
            configuration = value;
            nextTurn = null;
            if (composerLoaded && previous != null && !previous.SameRuntimes(value.Runtimes))
                ComposerChangedOnHost();
        }
    }
    Configuration configuration;

    public DeliveredSnapshot? Snapshot { get; private set; }
    public IReadOnlyList<DeliveredMessage> Messages { get; private set; } = Array.Empty<DeliveredMessage>();
    bool transcriptNeedsFullSnapshot;
    public Dictionary<string, DeliveredMessage> Payloads { get; } = [];

    public string Next { get; private set; }
    bool nextChosen;
    string? intentRuntime;
    readonly Dictionary<string, TurnChoice> intent = [];
    readonly Dictionary<string, RuntimeComposerChoices> runtimeChoices = [];
    readonly Dictionary<string, Catalog> catalogs = [];
    public (string? Environment, string? Runtime) DirectoryOwner => DirectoryOwnerOf(Next);

    (string? Environment, string? Runtime) DirectoryOwnerOf(string runtimeId) =>
        Configuration.Catalog.Environment(runtimeId) is { } environment ? (environment.Id, null) : (null, runtimeId);

    string? ExactDirectoryAt(string runtimeId) =>
        (Target.DraftDirectoryEnvironment, Target.DraftDirectoryRuntime) == DirectoryOwnerOf(runtimeId)
            ? Target.DraftDirectory : null;

    string? ExactDirectory => ExactDirectoryAt(Next);
    public string? Cwd => ExactDirectory ?? ProjectAt(Next)?.Directories.FirstOrDefault();

    WorkingDirectoryProject? ProjectAt(string runtimeId) =>
        Configuration.DirectoryProjects.GetValueOrDefault(runtimeId)?.FirstOrDefault(project => project.Project == Target.Project);

    public IEnumerable<RuntimeInstance> ExecutionAgents => Configuration.Runtimes.Where(runtime =>
        !Target.Unsent || (Target.DraftDirectory != null
            ? ExactDirectoryAt(runtime.Id) != null
            : Target.Project == null || ProjectAt(runtime.Id) != null));
    bool ProjectExecutionReady => !Target.Unsent || Target.Project == null && Target.DraftDirectory == null
        || ExecutionAgents.Any(runtime => runtime.Id == Next) && (intentRuntime != null || ExecutionAgents.Take(2).Count() == 1);

    public string? ProjectIssue => !Target.Unsent ? null
        : Target.DraftDirectory != null && ExactDirectory == null ? L10n.Text("请在执行设置中选择原目录所在的运行环境，或在管理项目中清除指定目录。")
        : ProjectExecutionReady ? null
        : ExecutionAgents.Any() ? L10n.Text("请在执行设置中选择此项目的代理。")
        : L10n.Text("此项目在当前设备上缺少可用位置。可在管理项目中配置目录。");

    public void SelectProject(string? project, string? directory = null)
    {
        Target = Target with {
            Project = project, DraftDirectory = directory,
            DraftDirectoryEnvironment = directory != null ? DirectoryOwner.Environment : null,
            DraftDirectoryRuntime = directory != null ? DirectoryOwner.Runtime : null,
        };
        if (intentRuntime != null && !ExecutionAgents.Any(runtime => runtime.Id == intentRuntime))
        {
            intentRuntime = null;
            nextChosen = false;
            SaveIntent();
        }
        Next = intentRuntime ?? DefaultNewComposerRuntime();
        LoadCatalog(Next, false);
        _ = PollComposer();
        Notify();
    }

    public bool Busy { get; private set; }
    public string? Sending { get; private set; }
    public bool Accepted { get; private set; }
    int usersBeforeSending;
    readonly Dictionary<(string Message, int Block), (ulong Stamp, Task<AttachmentContent> Reading)> attachments = [];
    public bool Loading { get; private set; }
    string ReadKey => Problems.Key("conversation", Device, Target.ConversationID);
    bool closed;

    public event Action? Changed;

    public Conversation(Core core, Device device, Target target, Configuration configuration, ConversationActivityFact? activity)
    {
        this.core = core;
        Device = device;
        Target = target;
        Configuration = configuration;
        Next = target.Unsent ? DefaultNewComposerRuntime() : target.RuntimeID;
        Loading = !target.Unsent;
        ObserveActivity(activity);
        RestoreComposerCache();
        LoadChoices();
        LoadCatalog(Next, false);
    }

    IDisposable? observation;
    bool visible;

    public void SetVisible(bool visible)
    {
        this.visible = visible;
        if (visible && !closed)
        {
            observation ??= core.Changes.Subscribe(Device, Receive, composer: true, watch: Watch);
        }
        else
        {
            observation?.Dispose();
            observation = null;
        }
    }

    public void Close()
    {
        closed = true;
        SetVisible(false);
    }

    void Notify()
    {
        nextTurn = null;
        if (!closed)
        {
            ResumeComposerRead();
            Changed?.Invoke();
        }
    }

    Task<T> Call<T>(NativeOperation operation, Func<VeluneApplication, T> work) => core.Call(Device, operation, work);

    public string Title => Snapshot?.Conversation.Title.DisplayTitle() ?? (Target.Unsent ? L10n.Text("新会话") : Target.Title);

    public bool Running => Snapshot is { RunState: RunState.Running or RunState.Stopping };

    public bool SessionOpen => sent || Running || Interaction != null;
    bool sent;

    public string? InputLockMessage => Snapshot?.Actions.InputAccess switch {
        InputAccess.CheckingControl => L10n.Text("正在检查会话控制权…"),
        InputAccess.ExternalController => L10n.Text("另一个客户端正在控制此会话。草稿可继续编辑，暂不能发送。"),
        InputAccess.ControlUnavailable => L10n.Text("暂时无法确认会话控制权，正在重试。"),
        InputAccess.ExternalExecution => L10n.Text("此会话正在其他客户端执行。"),
        InputAccess.ReadOnly => ParentID == null ? L10n.Text("此会话当前不能提交消息。草稿可继续编辑。") : L10n.Text("子代理会话由父会话继续。"),
        _ => null,
    };
    public bool InputEditable => InputLockMessage == null;
    public bool DraftEditable => ParentID == null;

    public bool CanCancel => Snapshot?.Actions.CanCancel == true;
    public bool CanForceEnd => Snapshot is { RunState: RunState.Stopping, Actions.CanCancel: true };
    public string StopTitle => CanForceEnd ? L10n.Text("强制结束") : L10n.Text("停止");
    public string StopHelp => CanForceEnd ? L10n.Text("强制结束运行连接，本轮结果未知，发送队列暂停") : L10n.Text("停止当前生成");

    public bool Working => Running || Snapshot is { RunState: RunState.Elsewhere };

    public string? ParentID => Snapshot?.Conversation.ParentConversationId;

    int UserMessages() => Messages.Count(message => message.Role == MessageRole.User);

    public RuntimeInteraction? Interaction => Snapshot?.PendingInteractions.FirstOrDefault();

    public void Load() => _ = ReadConversation();

    async Task ReadConversation()
    {
        if (Target.Unsent || closed || ReadingHistoryPage)
        {
            return;
        }
        if (Snapshot == null)
        {
            if (await ReadHistoryPage(null))
            {
                await PollComposer();
            }
            return;
        }
        var target = Target;
        var requestedFrom = Snapshot;
        try
        {
            var read = await Call(NativeOperation.ConversationRead, application => application.ReadConversation(target.RuntimeID, target.ConversationID));
            Apply(read.Snapshot, requestedFrom);
            Problems.Recovered(ReadKey);
        }
        catch (Exception failure)
        {
            Problems.Failing(ReadKey, L10n.Text("读取会话「{value}」", Title), failure, Device);
        }
        Loading = false;
        Notify();
    }

    ConversationWatch? Watch() => Snapshot is { } snapshot
        ? new(snapshot.ContextRuntimeId, snapshot.Conversation.Id, snapshot.Cursor) : null;

    async Task Receive(DeviceChangeFeeds.Update change)
    {
        if (closed || !visible) return;
        if (change.Initial || change.Composer) ComposerChangedOnHost();
        if (closed || !visible) return;
        if (Snapshot is not { } snapshot)
        {
            if (change.Initial) await ReadConversation();
            return;
        }

        try
        {
            var changed = false;
            if (change.Watch == Watch())
            {
                if (change.Transcript is SnapshotUpdate.Changed delivery) changed = Merge(delivery.Snapshot, snapshot);
                if (change.Transcript is SnapshotUpdate.Absent || transcriptNeedsFullSnapshot)
                {
                    var full = await Call(NativeOperation.ConversationRead, application => ReadFull(application, snapshot));
                    changed |= full != null && Merge(full, snapshot);
                }
            }
            else if (change.Initial || transcriptNeedsFullSnapshot)
            {
                await ReadConversation();
            }
            if (changed) Notify();
            Problems.Recovered(ReadKey);
        }
        catch (Exception failure)
        {
            Problems.Failing(ReadKey, L10n.Text("读取会话「{value}」", Title), failure, Device);
        }
    }

    static DeliveredSnapshot? ReadFull(VeluneApplication application, DeliveredSnapshot snapshot) =>
        application.ReadConversation(snapshot.Conversation.RuntimeId, snapshot.Conversation.Id).Snapshot;

    void Apply(DeliveredSnapshot? snapshot, DeliveredSnapshot? requestedFrom)
    {
        if (snapshot != null)
        {
            Merge(snapshot, requestedFrom);
        }
    }

    static TranscriptDeliveryPosition DeliveryPosition(DeliveredSnapshot snapshot) =>
        new(snapshot.ContextRuntimeId, snapshot.Conversation.Id, snapshot.Cursor);

    static bool SharesDeliveryGeneration(DeliveredSnapshot current, DeliveredSnapshot previous) =>
        current.ContextRuntimeId == previous.ContextRuntimeId && current.Conversation.Id == previous.Conversation.Id &&
        current.Cursor.Generation == previous.Cursor.Generation;

    bool Merge(DeliveredSnapshot snapshot, DeliveredSnapshot? requestedFrom)
    {
        if (closed) return false;
        var current = Snapshot;
        var disposition = VeluneApplicationApiMethods.ClassifyTranscriptDelivery(
            current == null ? null : DeliveryPosition(current), DeliveryPosition(snapshot), snapshot.Base,
            ReferenceEquals(current, requestedFrom));
        if (disposition == TranscriptDeliveryDisposition.Ignore) return false;
        if (disposition == TranscriptDeliveryDisposition.ReadFull)
        {
            transcriptNeedsFullSnapshot = true;
            return false;
        }

        var order = snapshot.MessageIds.ToHashSet();
        var changed = new HashSet<string>();
        Dictionary<string, DeliveredMessage> known = disposition == TranscriptDeliveryDisposition.ApplyDelta
            ? Messages.ToDictionary(message => message.Id) : [];
        foreach (var message in snapshot.Messages)
        {
            if (!order.Contains(message.Id) || !changed.Add(message.Id))
            {
                transcriptNeedsFullSnapshot = true;
                return false;
            }
            known[message.Id] = message;
        }
        if (order.Count != snapshot.MessageIds.Length || !order.All(known.ContainsKey))
        {
            transcriptNeedsFullSnapshot = true;
            return false;
        }

        if (current == null || !SharesDeliveryGeneration(current, snapshot))
        {
            Payloads.Clear();
            attachments.Clear();
        }
        else
        {
            foreach (var id in Payloads.Keys.Where(id => !order.Contains(id) || known[id].Stamp != Payloads[id].Stamp).ToArray())
            {
                Payloads.Remove(id);
            }
        }
        transcriptNeedsFullSnapshot = false;
        if (current?.OlderCursor != snapshot.OlderCursor)
        {
            historyPageFailure = null;
            RefreshHistoryRequired = false;
        }
        InstallSnapshot(snapshot, snapshot.MessageIds.Select(id => known[id]).ToArray());
        return true;
    }

    void InstallSnapshot(DeliveredSnapshot snapshot, IReadOnlyList<DeliveredMessage> messages)
    {
        Messages = messages;
        nextTurn = null;
        Target = new Target(snapshot.ContextRuntimeId, snapshot.Conversation.Id, snapshot.Conversation.Title.DisplayTitle());
        Snapshot = snapshot;
        if (Sending != null && Accepted && (UserMessages() > usersBeforeSending || !Working))
        {
            Sending = null;
        }
        if (!nextChosen)
        {
            FollowCurrentRuntime();
        }
    }

    async void Act(string source, NativeOperation operation, Func<VeluneApplication, string, string, SnapshotResult> work)
    {
        if (Busy || Snapshot is not { } snapshot)
        {
            return;
        }
        Busy = true;
        Notify();
        var (runtimeID, id) = (snapshot.ContextRuntimeId, snapshot.Conversation.Id);
        try
        {
            Apply((await Call(operation, application => work(application, runtimeID, id))).Snapshot, snapshot);
        }
        catch (Exception failure)
        {
            Problems.Report(source, failure, Device);
        }
        Busy = false;
        Notify();
    }

    (string ConversationId, string RecoveryId)? continuationRecovery;

    Exception? ContinuationFailure(SnapshotResult? result)
    {
        if (result?.Continuation is not { } receipt) return null;
        if (receipt.Dispatch is ContinuationDispatch.Accepted { Diagnostic: { } diagnostic })
            Problems.Report(L10n.Text("发送消息"), L10n.Diagnostic(diagnostic.Message), Device);
        var failure = VeluneApplicationApiMethods.ContinuationInputFailure(receipt);
        if (failure == null) return null;
        var detail = L10n.Diagnostic(failure.Message);
        if (receipt.Association is ContinuationAssociation.Pending { RecoveryId: { } recoveryId })
        {
            continuationRecovery = (receipt.ConversationId, recoveryId);
            detail = L10n.Text("{value} 再次提交可完成关联。", detail);
        }
        return new InvalidOperationException(detail);
    }

    async Task<bool> CompleteContinuationAssociation()
    {
        if (Snapshot is not { } snapshot || continuationRecovery is not { } pending ||
            pending.ConversationId != snapshot.Conversation.Id || Busy)
            return false;
        Busy = true;
        Notify();
        try
        {
            await Call(NativeOperation.ConversationWrite, application => application.RecoverContinuationAssociation(
                snapshot.Conversation.RuntimeId, pending.ConversationId, pending.RecoveryId));
            continuationRecovery = null;
            await ReadConversation();
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("完成原生副本关联"), failure, Device);
        }
        finally
        {
            Busy = false;
            Notify();
        }
        return false;
    }

    public async Task<bool> Send(string text)
    {
        if (continuationRecovery is { } pending && pending.ConversationId == Snapshot?.Conversation.Id)
            return await CompleteContinuationAssociation();
        text = text.Trim();
        if (!ComposerReady || Busy || composing || Snapshot?.RunState == RunState.Stopping || Loading || Uploading > 0 || (text.Length == 0 && Attached.Count == 0) || Next.Length == 0)
        {
            return false;
        }
        if (FollowUp is { CanQueue: true })
        {
            return await Queue(text);
        }
        if (activityRunning || Snapshot is { Actions.CanSend: false })
        {
            return false;
        }
        var execution = NextTurn;
        var turn = Turn(text, execution);
        var sentAttachments = Attached.ToList();
        var selection = execution.Model;
        var targetChoices = ComposerTargetContent();
        var runtimeID = execution.RuntimeId;
        var draftTarget = Target;
        var project = Target.Unsent ? ProjectAt(runtimeID) : null;
        var cwd = Target.Unsent ? ExactDirectory ?? (project?.CanSelectProject == false ? project.Directories.FirstOrDefault() : null) : null;
        var inputId = composerInput?.Id;
        if (!await PrepareComposerSubmission() || draftTarget.Unsent && (draftTarget != Target || runtimeID != Next || ProjectIssue != null)) return false;
        Attached.RemoveAll(sentAttachments.Contains);
        var existing = Snapshot is { } snapshot ? (snapshot.ContextRuntimeId, snapshot.Conversation.Id) : default((string, string)?);
        var creating = existing == null;
        Busy = true;
        composerRequest = ComposerSubmission.Phase.Sending;
        Sending = text;
        Accepted = false;
        usersBeforeSending = UserMessages();
        Notify();
        try
        {
            if (existing == null) {
                var created = (await Call(NativeOperation.ConversationWrite, application =>
                    project is { CanSelectProject: true } && cwd == null
                        ? application.CreateConversationInProject(runtimeID, project.Project, selection)
                        : application.CreateConversation(runtimeID, cwd, selection))).Snapshot
                    ?? throw new InvalidOperationException(L10n.Text("设备没有返回新会话"));
                if (inputId == null || composerOwner == null) throw new InvalidOperationException(L10n.Text("输入身份尚未恢复"));
                pendingCreation = new(inputId, composerOwner, created.Conversation.RuntimeId, created.Conversation.Id, targetChoices);
                CacheComposer();
                await CompleteCreation(created);
                Notify();
                existing = (created.ContextRuntimeId, created.Conversation.Id);
            }
            var (source, id) = existing.Value;
            var requestedFrom = Snapshot;
            SnapshotResult? result = null;
            try
            {
                result = await Call(NativeOperation.Send, application => application.SendTurn(source, id, runtimeID, selection, turn));
            }
            catch (Exception failure) when (DeliveryAccepted(failure))
            {
                Problems.Report(L10n.Text("发送消息"), failure, Device);
            }
            if (ContinuationFailure(result) is { } incomplete)
            {
                if (result?.Snapshot is { } retained) Apply(retained, requestedFrom);
                throw incomplete;
            }
            Accepted = true;
            this.sent = true;
            if (creating)
            {
                CacheComposer();
            }
            Apply(result?.Snapshot, requestedFrom);
            if (UserMessages() > usersBeforeSending) Sending = null;
            return true;
        }
        catch (Exception failure)
        {
            if (Accepted)
            {
                Problems.Failing(ReadKey, L10n.Text("读取会话「{value}」", Title), failure, Device);
                return true;
            }
            Sending = null;
            Attached.InsertRange(0, sentAttachments);
            ComposerChanged();
            ApplyComposerPermissionFailure(failure);
            Problems.Report(L10n.Text("发送消息"), failure, Device);
            return false;
        }
        finally
        {
            Busy = false;
            composerRequest = null;
            Notify();
        }
    }

    public async void Stop()
    {
        if (!CanCancel || Busy || Snapshot is not { } snapshot) return;
        composerRequest = ComposerSubmission.Phase.Stopping;
        try
        {
            await Change(StopTitle, NativeOperation.Cancel, application => application.Cancel(snapshot.ContextRuntimeId, snapshot.Conversation.Id));
        }
        finally
        {
            composerRequest = null;
            Notify();
        }
    }

    public void Reply(string interaction, RuntimeInteractionReply reply) =>
        Act(L10n.Text("回复代理的请求"), NativeOperation.Reply, (application, runtimeID, id) => application.ReplyRuntimeInteraction(runtimeID, id, interaction, reply));

    public async void LoadPayload(string messageID)
    {
        if (Snapshot is not { } snapshot || !Messages.Any(message => message.Id == messageID))
        {
            return;
        }
        try
        {
            var messages = await Call(NativeOperation.ConversationRead, application =>
                application.MessagePayloads(snapshot.ContextRuntimeId, snapshot.Conversation.Id, [messageID]));
            if (closed || Snapshot is not { } current || !SharesDeliveryGeneration(current, snapshot)) return;
            foreach (var loaded in messages.Where(candidate => Messages.Any(shown => shown.Id == candidate.Id && shown.Stamp == candidate.Stamp)))
            {
                Payloads[loaded.Id] = loaded;
            }
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("读取消息内容"), failure, Device);
        }
        Notify();
    }

    public Task<string> OpenTranscriptFile(DeliveredMessage message, TranscriptFileSource source)
    {
        var snapshot = Snapshot!;
        return Call(NativeOperation.ConversationRead, application => application.OpenTranscriptFile(
            snapshot.ContextRuntimeId, snapshot.Conversation.Id,
            new HistoryPageMessageReference(message.Id, message.Stamp), source,
            Path.Combine(Path.GetTempPath(), "Velune", "opened-transcript-files")));
    }

    public (string Runtime, string? Conversation, string? Directory)? FileCompletionTarget()
    {
        if (Next.Length == 0) return null;
        if (Target.Unsent) return Cwd is { } directory ? (Next, null, directory) : null;
        if (Snapshot is not { } snapshot) return null;
        if (Next == snapshot.ContextRuntimeId) return (Next, snapshot.Conversation.Id, null);
        return ProjectAt(Next)?.Directories.FirstOrDefault() is { } targetDirectory
            ? (Next, null, targetDirectory) : null;
    }

    public Task<string[]> CompleteAgentFiles((string Runtime, string? Conversation, string? Directory) target) =>
        Call(NativeOperation.ConversationRead, application => application.CompleteAgentFiles(target.Runtime, target.Conversation, target.Directory));

    public Task<AttachmentContent> ReadAttachment(DeliveredMessage message, int block)
    {
        var key = (message.Id, block);
        if (attachments.TryGetValue(key, out var cached) && cached.Stamp == message.Stamp && !cached.Reading.IsFaulted)
            return cached.Reading;
        var snapshot = Snapshot!;
        var reading = Call(NativeOperation.ConversationRead, application => application.ReadDeliveredAttachment(snapshot.ContextRuntimeId, snapshot.Conversation.Id, message.Id, (uint)block, message.Stamp));
        attachments[key] = (message.Stamp, reading);
        return reading;
    }

    void FollowCurrentRuntime()
    {
        var next = preparedComposerTarget?.DefaultRuntimeId ?? Snapshot!.ContextRuntimeId;
        if (next != Next)
        {
            Next = next;
            LoadCatalog(next, false);
        }
    }

    public Catalog? NextCatalog => catalogs.GetValueOrDefault(Next);

    public NextTurn NextTurn => nextTurn ??= PreparedNextTurn() ?? VeluneApplicationApiMethods.ResolveNextTurn(new NextTurnInput(
        Next,
        Configuration.RuntimeType(Next),
        Configuration.Providers(Next),
        Configuration.Runtime(Next) is { } runtime
            ? VeluneBindingsMethods.RuntimeNewConversationChoice(runtime)
            : new NewConversationChoice.LastChosen(),
        Catalog: NextCatalog?.Observation,
        TurnSettings: Snapshot?.TranscriptTurns.Select(turn => turn.Settings).OfType<TurnSettings>().ToArray() ?? [],
        ConversationRuntimeId: Snapshot?.Conversation.RuntimeId,
        ModelRecordKey: Snapshot?.ModelRecordKey,
        Kept: intent.TryGetValue(Next, out var kept) ? kept : null,
        RuntimeChoices: runtimeChoices.GetValueOrDefault(Next)));
    NextTurn? nextTurn;

    public string ModelName() => NextTurn.Model == null ? L10n.Text("代理默认") : NextTurn.ModelName ?? L10n.Text("选择模型");

    public void Choose(TurnChoiceChange change)
    {
        if (VeluneApplicationApiMethods.ChangeComposerTarget(NextTurn, ComposerTargetContent(), composerOwner ?? "", runtimeChoices.GetValueOrDefault(Next), change) is not { } update)
        {
            return;
        }
        ReceiveTargetChoices(update.Choices);
        SaveIntent();
        if (update.RuntimeChoices is { } choices)
        {
            runtimeChoices[Next] = choices;
            Write(L10n.Text("保存代理的选择"), NativeOperation.ConfigurationWrite, application => application.SetRuntimeComposerChoices(choices));
        }
        Notify();
    }

    public void ChooseRuntime(string id)
    {
        if (!ExecutionAgents.Any(runtime => runtime.Id == id)) return;
        Next = id;
        nextChosen = true;
        intentRuntime = id;
        if (Target.Unsent)
        {
            Target = Target with { RuntimeID = id };
        }
        SaveIntent();
        LoadCatalog(id, false);
        Notify();
    }

    void SaveIntent()
    {
        intentOwner = composerOwner;
        ComposerTargetChanged();
        _ = PollComposer();
    }

    async void LoadChoices()
    {
        try
        {
            var choices = await Call(NativeOperation.ConfigurationRead, application => application.ComposerChoices());
            foreach (var runtime in choices.Runtimes)
            {
                runtimeChoices[runtime.RuntimeId] = runtime;
            }

        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("读取输入区的选择"), failure, Device);
        }
        Notify();
    }

    public async void LoadCatalog(string runtimeID, bool again)
    {
        if (runtimeID.Length == 0 || (catalogs.ContainsKey(runtimeID) && !again))
        {
            return;
        }
        catalogs[runtimeID] = Catalog.Reading;
        Notify();
        try
        {
            var observed = await Call(NativeOperation.ConfigurationRead, application => application.RuntimeModelObservation(
                runtimeID, null, null, null, again ? RuntimeModelReadMode.Refresh : RuntimeModelReadMode.Automatic));
            catalogs[runtimeID] = new Catalog(observed.LastGood?.Models ?? [], false, observed.Failure?.Cause.Message ?? "", observed);
        }
        catch (Exception failure)
        {
            catalogs[runtimeID] = new Catalog([], false, Core.Describe(failure));
        }
        Notify();
    }

    async void Write(string source, NativeOperation operation, Action<VeluneApplication> work)
    {
        try
        {
            await Call(operation, application =>
            {
                work(application);
                return true;
            });
        }
        catch (Exception failure)
        {
            Problems.Report(source, failure, Device);
        }
    }
}
