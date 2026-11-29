namespace Velune;

// A tab's target owns its draft identity even before the view or runtime exists.
sealed record Target
{
    public string RuntimeID { get; init; }
    public string ConversationID { get; }
    public string Title { get; init; }
    public Guid? DraftId { get; }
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

    public TabState Save(string title) => new(RuntimeID, ConversationID, title, DraftId);
}

// A runtime's models as read for the composer.
sealed record Catalog(RuntimeModel[] Models, bool Loading, string Failure)
{
    public static readonly Catalog Reading = new([], true, "");
}

// One open conversation on a device: its transcript, pending interaction and
// next turn's choices. It changes on the UI thread only; Changed tells the
// view to show it again.
sealed partial class Conversation
{
    readonly Core core;
    public Device Device { get; }
    public Target Target { get; private set; }
    // The device's, kept current by the main window.
    public Configuration Configuration
    {
        get => configuration;
        set
        {
            configuration = value;
            nextTurn = null;
            if (composerLoaded) _ = PollComposer();
        }
    }
    Configuration configuration;

    public DeliveredSnapshot? Snapshot { get; private set; }
    public IReadOnlyList<DeliveredMessage> Messages { get; private set; } = Array.Empty<DeliveredMessage>();
    bool transcriptNeedsFullSnapshot;
    // Deferred contents read on request, by message ID.
    public Dictionary<string, DeliveredMessage> Payloads { get; } = [];

    // Next is the runtime the next turn runs on, which may differ from the
    // conversation's; it follows the conversation's current one until the
    // user picks another. intent holds this conversation's choices by
    // runtime, runtimeChoices what each runtime's new conversations start with.
    public string Next { get; private set; }
    bool nextChosen;
    string? intentRuntime;
    readonly Dictionary<string, TurnChoice> intent = [];
    readonly Dictionary<string, RuntimeComposerChoices> runtimeChoices = [];
    readonly Dictionary<string, Catalog> catalogs = [];
    // Where an unsent conversation will work; empty is the runtime's default.
    public string Cwd { get; set; } = "";

    public bool Busy { get; private set; }
    // Sending is the text of a message sent but not yet in the transcript;
    // Accepted tells the runtime took it.
    public string? Sending { get; private set; }
    public bool Accepted { get; private set; }
    int usersBeforeSending;
    // Attached images read for showing, by message and block.
    readonly Dictionary<string, Task<AttachmentContent>> attachments = [];
    public bool Loading { get; private set; }
    // ReadKey names this conversation's read among the problems.
    string ReadKey => Problems.Key("conversation", Device, Target.ConversationID);
    bool closed;

    public event Action? Changed;

    // An unsent conversation has no conversation ID; its first message starts it.
    public Conversation(Core core, Device device, Target target, Configuration configuration)
    {
        this.core = core;
        Device = device;
        Target = target;
        Configuration = configuration;
        Next = target.Unsent ? DefaultNewComposerRuntime() : target.RuntimeID;
        Loading = !target.Unsent;
        RestoreComposerCache();
        LoadChoices();
        LoadCatalog(Next, false);
        Load();
        Poll();
    }

    // Close stops the view's polling; the conversation itself goes on.
    public void Close() => closed = true;

    void Notify()
    {
        nextTurn = null;
        if (!closed)
        {
            Changed?.Invoke();
        }
    }

    // Call runs a blocking call on the thread pool against the device.
    Task<T> Call<T>(NativeOperation operation, Func<VeluneApplication, T> work) => core.Call(Device, operation, work);

    public string Title => Snapshot?.Conversation.Title.DisplayText() ?? (Target.Unsent ? "新会话" : Target.Title);

    public bool Running => Snapshot is { RunState: RunState.Running or RunState.Stopping };

    // SessionOpen tells the device holds this conversation's runtime session:
    // it runs or waits, or this view sent to it. Reading a conversation
    // opens none, and what only a session knows, such as an ACP Agent's
    // options, waits for one.
    public bool SessionOpen => sent || Running || Interaction != null;
    bool sent;

    public string? InputLockMessage => Snapshot?.Actions.InputAccess switch {
        InputAccess.CheckingControl => "正在检查会话控制权…",
        InputAccess.ExternalController => "另一个客户端正在控制此会话。草稿可继续编辑，暂不能发送。",
        InputAccess.ControlUnavailable => "暂时无法确认会话控制权，正在重试。",
        InputAccess.ExternalExecution => "此会话正在其他客户端执行。",
        InputAccess.ReadOnly => ParentID == null ? "此会话当前不能提交消息。草稿可继续编辑。" : "子 Agent 会话由父会话继续。",
        _ => null,
    };
    public bool InputEditable => InputLockMessage == null;
    public bool DraftEditable => ParentID == null;

    public bool CanCancel => !stopRequested && Snapshot is { RunState: RunState.Running, Actions.CanCancel: true };

    // Working includes a turn the runtime runs for another client: running is
    // what matters, not where it started.
    public bool Working => Running || Snapshot is { RunState: RunState.Elsewhere };

    // A native sub-agent's conversation continues from the one that started it.
    public string? ParentID => Snapshot?.Conversation.ParentConversationId;

    int UserMessages() => Messages.Count(message => message.Role == MessageRole.User);

    public RuntimeInteraction? Interaction => Snapshot?.PendingInteractions.FirstOrDefault();

    // Load reads the conversation; reading the list again reads it again too.
    public async void Load()
    {
        if (Target.Unsent)
        {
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
            Problems.Failing(ReadKey, "读取会话「" + Title + "」", failure, Device);
        }
        Loading = false;
        Notify();
    }

    // Poll follows the conversation: quickly while it runs, slowly otherwise.
    async void Poll()
    {
        while (!closed)
        {
            await PollComposer();
            await Task.Delay(Running ? 700 : 3_000);
            if (closed || Snapshot is not { } snapshot)
            {
                continue;
            }
            try
            {
                var readFull = transcriptNeedsFullSnapshot;
                var update = await Call(NativeOperation.ConversationRead, application => Update(application, snapshot, readFull));
                if (update != null && Merge(update, snapshot))
                {
                    Notify();
                }
                Problems.Recovered(ReadKey);
            }
            catch (Exception failure)
            {
                Problems.Failing(ReadKey, "读取会话「" + Title + "」", failure, Device);
            }
        }
    }

    static DeliveredSnapshot? Update(VeluneApplication application, DeliveredSnapshot snapshot, bool readFull) =>
        readFull ? ReadFull(application, snapshot) :
        application.SnapshotUpdate(snapshot.ContextRuntimeId, snapshot.Conversation.Id, snapshot.Cursor) switch
        {
            SnapshotUpdate.Changed changed => changed.Snapshot,
            // The device let the conversation go (it restarted, for one); read it again.
            SnapshotUpdate.Absent => ReadFull(application, snapshot),
            _ => null,
        };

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
        Messages = snapshot.MessageIds.Select(id => known[id]).ToArray();
        nextTurn = null;
        Target = new Target(snapshot.ContextRuntimeId, snapshot.Conversation.Id, snapshot.Conversation.Title.DisplayText());
        Snapshot = snapshot;
        if (snapshot.RunState is not (RunState.Running or RunState.Stopping)) stopRequested = false;
        // The sent message shows until the transcript has it, or its turn ends without it.
        if (Sending != null && Accepted && (UserMessages() > usersBeforeSending || !Working))
        {
            Sending = null;
        }
        if (!nextChosen)
        {
            FollowCurrentRuntime();
        }
        return true;
    }

    // Act runs one write at a time; a failure goes to 问题 under source.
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

    // Send sends text and the attachments as the next turn, or queues them
    // while a turn runs; false keeps them in the composer.
    public async Task<bool> Send(string text)
    {
        text = text.Trim();
        if (!ComposerReady || Busy || composing || stopRequested || Snapshot?.RunState == RunState.Stopping || Loading || Uploading > 0 || (text.Length == 0 && Attached.Count == 0) || Next.Length == 0)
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
        var turn = Turn(text);
        var sentAttachments = Attached.ToList();
        var selection = NextTurn.Model;
        var targetChoices = ComposerTargetContent();
        var runtimeID = Next;
        var cwd = Target.Unsent && Cwd.Trim().Length > 0 ? Cwd.Trim() : null;
        var inputId = composerInput?.Id;
        if (!await PrepareComposerSubmission()) return false;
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
                var created = (await Call(NativeOperation.ConversationWrite, application => application.CreateConversation(runtimeID, cwd, selection))).Snapshot
                    ?? throw new InvalidOperationException("设备没有返回新会话");
                if (inputId == null || composerOwner == null) throw new InvalidOperationException("输入身份尚未恢复");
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
            catch (BindingException.Diagnostic failure) when (failure.code == "message_delivery_accepted")
            {
                // The conversation poll will fetch the missing snapshot.
            }
            Accepted = true;
            this.sent = true;
            if (creating)
            {
                // The choices made before the first message are the created conversation's.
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
                Problems.Failing(ReadKey, "读取会话「" + Title + "」", failure, Device);
                return true;
            }
            Sending = null;
            // What was sent goes back to the composer, ahead of anything attached since.
            Attached.InsertRange(0, sentAttachments);
            ComposerChanged();
            Problems.Report("发送消息", failure, Device);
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
        stopRequested = true;
        Notify();
        if (!await Change("停止", NativeOperation.Cancel, application => application.Cancel(snapshot.ContextRuntimeId, snapshot.Conversation.Id)))
        {
            stopRequested = false;
            Notify();
        }
    }

    public void Reply(string interaction, RuntimeInteractionReply reply) =>
        Act("回复运行时的请求", NativeOperation.Reply, (application, runtimeID, id) => application.ReplyRuntimeInteraction(runtimeID, id, interaction, reply));

    // LoadPayload reads a message's whole content: large reasoning and tool
    // output arrive by size only.
    public async void LoadPayload(string messageID)
    {
        if (Snapshot is not { } snapshot)
        {
            return;
        }
        try
        {
            var messages = await Call(NativeOperation.ConversationRead, application => application.MessagePayloads(snapshot.ContextRuntimeId, snapshot.Conversation.Id, [messageID]));
            if (closed || Snapshot is not { } current || !SharesDeliveryGeneration(current, snapshot)) return;
            foreach (var message in messages.Where(loaded => Messages.Any(shown => shown.Id == loaded.Id && shown.Stamp == loaded.Stamp)))
            {
                Payloads[message.Id] = message;
            }
        }
        catch (Exception failure)
        {
            Problems.Report("读取消息内容", failure, Device);
        }
        Notify();
    }

    // ReadAttachment reads an attached image of a message, once.
    public Task<AttachmentContent> ReadAttachment(string messageID, int block)
    {
        var key = $"{messageID}/{block}";
        if (!attachments.TryGetValue(key, out var reading) || reading.IsFaulted)
        {
            var (runtimeID, id) = (Snapshot!.ContextRuntimeId, Snapshot.Conversation.Id);
            reading = Call(NativeOperation.ConversationRead, application => application.ReadAttachment(runtimeID, id, messageID, (uint)block));
            attachments[key] = reading;
        }
        return reading;
    }

    // FollowCurrentRuntime points the next turn at the runtime the
    // conversation last ran on.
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

    // NextTurn is what the next turn goes with and what the composer offers
    // for it, as the core resolves them from this conversation's choices and
    // the runtime's catalog. It is resolved again after any change.
    public NextTurn NextTurn => nextTurn ??= PreparedNextTurn() ?? VeluneApplicationApiMethods.ResolveNextTurn(new NextTurnInput(
        Next,
        Configuration.RuntimeType(Next),
        Configuration.Providers(Next),
        Configuration.Runtime(Next) is { } runtime
            ? VeluneBindingsMethods.RuntimeNewConversationChoice(runtime)
            : new NewConversationChoice.LastChosen(),
        NextCatalog is { Loading: false, Failure: "" } read ? read.Models : null,
        Snapshot?.TranscriptTurns.Select(turn => turn.Settings).OfType<TurnSettings>().ToArray() ?? [],
        Snapshot?.Conversation.RuntimeId,
        Snapshot?.ModelRecordKey,
        intent.TryGetValue(Next, out var kept) ? kept : null,
        runtimeChoices.GetValueOrDefault(Next)));
    NextTurn? nextTurn;

    public string ModelName() => NextTurn.Model == null ? "运行时默认" : NextTurn.ModelName ?? "选择模型";

    // Choose changes a part of this conversation's choice for the next
    // turn's runtime; the core tells when it also becomes what the runtime
    // offers first next time.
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
            Write("保存运行时的选择", NativeOperation.ConfigurationWrite, application => application.SetRuntimeComposerChoices(choices));
        }
        Notify();
    }

    public void ChooseRuntime(string id)
    {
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

    // SaveIntent keeps the conversation's choices; an unsent one's are kept
    // once it is created.
    void SaveIntent()
    {
        intentOwner = composerOwner;
        ComposerTargetChanged();
        _ = PollComposer();
    }

    // LoadChoices reads what the device keeps of the composer's choices.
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
            Problems.Report("读取输入区的选择", failure, Device);
        }
        Notify();
    }

    // LoadCatalog reads a runtime's models once; again only when asked.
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
            catalogs[runtimeID] = new Catalog(await Call(NativeOperation.ConfigurationRead, application => application.RuntimeModels(runtimeID)), false, "");
        }
        catch (Exception failure)
        {
            // The model menu says why it lists none and reads again on
            // request; a catalog busy with a running turn is no problem.
            catalogs[runtimeID] = new Catalog([], false, Core.Describe(failure));
        }
        Notify();
    }

    // Write saves a choice on the device; a failure goes to 问题 under source.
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
