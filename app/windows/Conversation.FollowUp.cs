namespace Velune;

sealed record Attachment(string Reference, string Name, bool Image, ComposerAttachment? Content = null);

sealed partial class Conversation
{
    static readonly string[] imageExtensions = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".heic"];

    public List<Attachment> Attached { get; } = [];
    public int Uploading { get; private set; }
    public string? AttachmentAddFailure { get; private set; }
    public AcpConfigOption[] SessionOptions { get; private set; } = [];
    (string Runtime, string Conversation)? sessionOptionsTarget;

    public FollowUp? FollowUp => Snapshot?.FollowUp;

    ComposedTurn Turn(string text, NextTurn execution) =>
        ComposerTurnRequest.Create(text, [.. Attached.Select(attachment => attachment.Reference)], intent.GetValueOrDefault(execution.RuntimeId));

    public async Task<string> Draft() { await PollComposer(); return composerText; }
    public bool SaveDraft(string text)
    {
        composerText = text;
        var saved = ComposerChanged();
        _ = PollComposer();
        return saved;
    }

    public Task Attach(string name, byte[] bytes) => Attach(name, (ulong)bytes.LongLength, bytes);

    public async Task Attach(string name, ulong size, byte[]? bytes = null)
    {
        if (!DraftEditable) return;
        AttachmentAddFailure = null;
        Uploading++;
        Notify();
        try
        {
            var uploaded = await Call(NativeOperation.ConversationWrite, application => size > VeluneApplicationApiMethods.ComposerAttachmentByteLimit()
                ? application.DeclareOversizedComposerAttachment(name, size)
                : application.UploadComposerAttachment(name, bytes ?? throw new InvalidOperationException(L10n.Text("缺少附件内容"))));
            Attached.Add(new Attachment("composer:" + uploaded.Id, uploaded.Name, imageExtensions.Contains(Path.GetExtension(name).ToLowerInvariant()), uploaded));
            ComposerChanged(); await PollComposer();
        }
        catch (Exception failure)
        {
            AttachmentAddFailure = Core.Describe(failure);
            Problems.Report(L10n.Text("上传附件「{value}」", name), failure, Device);
        }
        Uploading--;
        Notify();
    }

    public void Detach(Attachment attachment)
    {
        if (!DraftEditable) return;
        Attached.Remove(attachment); ComposerChanged(); _ = PollComposer();
        Notify();
    }

    async Task<bool> Queue(string text)
    {
        if (Snapshot is not { } snapshot)
        {
            return false;
        }
        var execution = NextTurn;
        var operation = new SendQueueOperation.Add(snapshot.ContextRuntimeId, execution.RuntimeId, execution.Model, Turn(text, execution));
        if (!await PrepareComposerSubmission()) return false;
        if (!await Change(L10n.Text("更改发送队列"), NativeOperation.ConversationWrite, application => application.SendQueue(snapshot.ContextRuntimeId, snapshot.Conversation.Id, operation), ApplyComposerPermissionFailure))
        {
            return false;
        }
        Attached.Clear();
        Notify();
        return true;
    }

    public string? QueuedEditIssue(string conversationID, string id, ulong revision)
    {
        var current = Snapshot?.Conversation.Id == conversationID ? FollowUp?.Queue.FirstOrDefault(item => item.Id == id) : null;
        if (current == null) return L10n.Text("这条消息已离开发送队列，修改仍保留在这里。");
        return current.EditContext?.Revision != revision ? L10n.Text("这条消息已在别处修改。可复制当前修改，再重新打开编辑。") : null;
    }

    public Task<bool> ReplaceQueued(string conversationID, string id, ulong revision, string runtimeID, TurnChoice choice,
        uint[] retainedAttachments, string text, string[] newAttachments, Action<string> failed)
    {
        if (QueuedEditIssue(conversationID, id, revision) is { } issue)
        {
            failed(issue);
            return Task.FromResult(false);
        }
        var turn = new ComposedTurn(Text: text.Trim(), Effort: choice.Effort, Attachments: newAttachments, PermissionMode: choice.PermissionMode);
        var operation = new SendQueueOperation.Replace(id, revision, runtimeID, choice.Model, retainedAttachments, turn);
        var sourceRuntimeID = Snapshot!.ContextRuntimeId;
        return Change(L10n.Text("保存排队消息"), NativeOperation.ConversationWrite,
            application => application.SendQueue(sourceRuntimeID, conversationID, operation), problem => failed(Core.Describe(problem)));
    }

    public async Task<Attachment> UploadQueuedAttachment(string name, byte[] bytes)
    {
        var uploaded = await Call(NativeOperation.ConversationWrite, application => application.UploadComposerAttachment(name, bytes));
        return new Attachment("composer:" + uploaded.Id, uploaded.Name, imageExtensions.Contains(Path.GetExtension(name).ToLowerInvariant()), uploaded);
    }

    public Catalog? QueuedEditCatalog(string runtimeID) => catalogs.GetValueOrDefault(runtimeID);

    public NextTurn ResolveQueuedExecution(string runtimeID, TurnChoice choice) =>
        VeluneApplicationApiMethods.ResolveNextTurn(new NextTurnInput(
            runtimeID, Configuration.RuntimeType(runtimeID), Configuration.Providers(runtimeID),
            new NewConversationChoice.Chosen(choice),
            Catalog: QueuedEditCatalog(runtimeID) is { Loading: false, Failure: "" } catalog ? catalog.Models : null));

    public void RemoveQueued(QueuedMessage message) => Act(L10n.Text("移除排队的消息"), NativeOperation.ConversationWrite, (application, runtimeID, conversation) =>
        application.SendQueue(runtimeID, conversation, new SendQueueOperation.Remove(message.Id, message.EditContext?.Revision)));

    public void MoveQueued(QueuedMessage message, int index) => Act(L10n.Text("调整发送队列的顺序"), NativeOperation.ConversationWrite, (application, runtimeID, conversation) =>
        application.SendQueue(runtimeID, conversation, new SendQueueOperation.Move(message.Id, (uint)Math.Max(index, 0), message.EditContext?.Revision)));

    public void SteerQueued(QueuedMessage message) => Act(L10n.Text("插入本轮"), NativeOperation.ConversationWrite, (application, runtimeID, conversation) =>
        application.SendQueue(runtimeID, conversation, new SendQueueOperation.Steer(message.Id, message.EditContext?.Revision)));

    public void ResolveQueuedDelivery(QueuedMessage item, bool retry)
    {
        if (item.OperationId is not string operation || (retry && !InputEditable)) return;
        SendQueueOperation resolution = retry
            ? new SendQueueOperation.RetryUnknown(item.Id, operation)
            : new SendQueueOperation.DiscardUnknown(item.Id, operation);
        Act(retry ? L10n.Text("再次发送") : L10n.Text("丢弃"), NativeOperation.ConversationWrite, (application, runtimeID, conversation) =>
            application.SendQueue(runtimeID, conversation, resolution));
    }

    public void ResumeQueue() {
        if (!InputEditable) return;
        Act(L10n.Text("继续发送队列"), NativeOperation.ConversationWrite, (application, runtimeID, conversation) =>
            application.SendQueue(runtimeID, conversation, new SendQueueOperation.Resume()));
    }

    public void StopSubAgents() => Act(L10n.Text("停止子代理"), NativeOperation.Cancel, (application, runtimeID, conversation) => application.StopSubAgents(runtimeID, conversation));

    public void SetConversationHandoff(bool release)
    {
        var action = (release, FollowUp?.ControlHandoff) switch
        {
            (true, ControlHandoff.CanRelease) => L10n.Text("释放会话控制权"),
            (false, ControlHandoff.Releasing) => L10n.Text("取消交接"),
            (false, ControlHandoff.Released) => L10n.Text("恢复 Velune 执行"),
            _ => null,
        };
        if (action != null)
        {
            Act(action, NativeOperation.ConversationWrite,
                (application, runtimeID, conversation) => application.SetConversationHandoff(runtimeID, conversation, release));
        }
    }

    public async Task<bool> Steer(string text)
    {
        text = text.Trim();
        if (Snapshot is not { } snapshot || !CanSteer || (text.Length == 0 && Attached.Count == 0))
        {
            return false;
        }
        var target = NextTurn;
        var choice = intent.GetValueOrDefault(target.RuntimeId);
        var attachments = Attached.ToArray();
        var turn = new ComposedTurn(Text: text, Effort: null, PermissionMode: choice?.PermissionMode,
            Attachments: [.. attachments.Select(attachment => attachment.Reference)]);
        var acceptedWithoutSnapshot = false;
        var accepted = await Change(L10n.Text("插入本轮"), NativeOperation.Send,
            application => application.SteerTurn(snapshot.ContextRuntimeId, snapshot.Conversation.Id, turn, target.RuntimeId),
            failure => acceptedWithoutSnapshot = failure is BindingException.Diagnostic { code: "message_delivery_accepted" });
        if (!accepted && !acceptedWithoutSnapshot)
        {
            return false;
        }
        Attached.RemoveAll(attachment => attachments.Contains(attachment));
        Notify();
        return true;
    }

    string composerText = "";
    bool composing;
    bool activityRunning;
    ComposerSubmission.Phase? composerRequest;

    public void ObserveActivity(ActiveConversation? activity)
    {
        var running = activity?.RunState is RunState.Running or RunState.Stopping or RunState.Elsewhere;
        if (activityRunning == running) return;
        activityRunning = running;
        Notify();
    }

    public void UpdateComposer(string text, bool isComposing)
    {
        if (composerText == text && composing == isComposing) return;
        var changed = composerText != text;
        composerText = text;
        composing = isComposing;
        if (changed) ComposerChanged();
        Notify();
    }

    public bool CanSteerQueued => !Loading && composerRequest != ComposerSubmission.Phase.Stopping && FollowUp is { CanSteer: true };
    public bool CanSteer => CanSteerQueued && !Busy && !composing && Uploading == 0
        && composerLoaded && !composerUnbound && pendingCreation == null && composerRequest == null && AttachmentDeliveryIssue == null;

    public ComposerSubmission Submission
    {
        get
        {
            var phase = Snapshot?.RunState == RunState.Stopping ? ComposerSubmission.Phase.Stopping
                : composerRequest ?? (Running ? ComposerSubmission.Phase.Running
                : activityRunning || Loading || Busy ? ComposerSubmission.Phase.Blocked : ComposerSubmission.Phase.Idle);
            var ready = ComposerReady && !Busy && !Loading && Next.Length > 0 && Uploading == 0;
            var canSend = !activityRunning && ready && (Target.Unsent || Snapshot is { Actions.CanSend: true });
            return ComposerSubmission.Resolve(phase, !string.IsNullOrWhiteSpace(composerText) || Attached.Count > 0 || Uploading > 0,
                composing, canSend, ready && FollowUp is { CanQueue: true },
                ready && FollowUp is { CanResume: true } && Next == Snapshot?.ContextRuntimeId);
        }
    }

    public bool CanCompact => !Busy && !Loading && !activityRunning
        && FollowUp?.CanCompact == true && Next == Snapshot?.ContextRuntimeId;

    public async Task Compact()
    {
        if (!CanCompact || Snapshot is not { } snapshot) return;
        var selection = NextTurn.Model;
        await Change(L10n.Text("压缩上下文"), NativeOperation.Compact, application => application.CompactConversation(snapshot.ContextRuntimeId, snapshot.Conversation.Id, selection));
    }

    public async Task<bool> Continue()
    {
        if (Snapshot is not { } snapshot || !Submission.CanResume) return false;
        var execution = NextTurn;
        var choice = intent.GetValueOrDefault(execution.RuntimeId);
        if (!await PrepareComposerSubmission()) return false;
        composerRequest = ComposerSubmission.Phase.Resuming;
        try
        {
            var acceptedWithoutSnapshot = false;
            var completed = await Change(L10n.Text("继续"), NativeOperation.Send,
                application => application.ResumeTurn(snapshot.ContextRuntimeId, snapshot.Conversation.Id,
                    execution.Model, choice?.Effort, choice?.PermissionMode),
                failure => acceptedWithoutSnapshot = DeliveryAccepted(failure));
            return completed || acceptedWithoutSnapshot;
        }
        finally
        {
            composerRequest = null;
            Notify();
        }
    }

    static bool DeliveryAccepted(Exception failure) => failure is
        BindingException.Diagnostic { code: "message_delivery_accepted" };

    public async Task<string?> Edit(BindingMessageReference message, string expectedRevision, EditPlacement placement, string text, Action<Exception> failed)
    {
        if (Snapshot is not { } snapshot || snapshot.Conversation.Id != message.ConversationId ||
            snapshot.Conversation.RuntimeId != message.RuntimeId)
        {
            return null;
        }
        var turn = new ComposedTurn(Text: text.Trim(), Effort: null, Attachments: [], PermissionMode: null);
        DeliveredSnapshot? result = null;
        var done = await Change(L10n.Text("编辑消息"), NativeOperation.ConversationWrite, application =>
        {
            var edited = application.EditMessage(message, placement, null, turn, expectedRevision).Result;
            result = edited.Snapshot;
            return placement == EditPlacement.Fork && edited.Continuation == null ? new SnapshotResult(null) : edited;
        }, failed);
        return !done ? null : placement == EditPlacement.Fork ? result?.Conversation.Id : snapshot.Conversation.Id;
    }

    public Task<WorkingChanges> WorkingChanges(string runtimeID, string conversationID) =>
        core.Call(Device, NativeOperation.ConversationRead, application => application.WorkingChanges(runtimeID, conversationID));

    public EditableMessage? Editable(string messageID) => FollowUp?.Editable.FirstOrDefault(editable => editable.MessageId == messageID);

    async Task<bool> Change(string source, NativeOperation operation, Func<VeluneApplication, SnapshotResult> work, Action<Exception>? failed = null)
    {
        if (Busy)
        {
            return false;
        }
        Busy = true;
        Notify();
        var requestedFrom = Snapshot;
        try
        {
            var result = await Call(operation, work);
            if (result.Snapshot != null || result.Continuation == null)
                Apply(result.Snapshot, requestedFrom);
            if (ContinuationFailure(result) is { } incomplete) throw incomplete;
            return true;
        }
        catch (Exception failure)
        {
            Problems.Report(source, failure, Device);
            failed?.Invoke(failure);
            return false;
        }
        finally
        {
            Busy = false;
            Notify();
        }
    }

    public async void LoadSessionOptions()
    {
        if (Snapshot is not { } snapshot || Configuration.RuntimeType(snapshot.ContextRuntimeId) is not { SessionOptions: true })
        {
            SessionOptions = [];
            sessionOptionsTarget = null;
            return;
        }
        var target = (snapshot.ContextRuntimeId, snapshot.Conversation.Id);
        try
        {
            var options = await Call(NativeOperation.ConfigurationRead, application => application.AcpSessionConfig(snapshot.ContextRuntimeId, snapshot.Conversation.Id));
            if (closed || Snapshot is not { } current || (current.ContextRuntimeId, current.Conversation.Id) != target) return;
            SessionOptions = options;
            sessionOptionsTarget = target;
        }
        catch (Exception failure)
        {
            if (closed || Snapshot is not { } current || (current.ContextRuntimeId, current.Conversation.Id) != target) return;
            SessionOptions = [];
            sessionOptionsTarget = null;
            Problems.Report(L10n.Text("读取 ACP 会话选项"), failure, Device);
        }
        Notify();
    }

    public async void SetSessionOption(string id, AcpConfigValue value)
    {
        if (Snapshot is not { } snapshot)
        {
            return;
        }
        var target = (snapshot.ContextRuntimeId, snapshot.Conversation.Id);
        try
        {
            var options = await Call(NativeOperation.ConfigurationWrite, application => application.SetAcpSessionConfig(snapshot.ContextRuntimeId, snapshot.Conversation.Id, id, value));
            if (closed || Snapshot is not { } current || (current.ContextRuntimeId, current.Conversation.Id) != target) return;
            SessionOptions = options;
            sessionOptionsTarget = target;
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("设置 ACP 会话选项"), failure, Device);
        }
        Notify();
    }

    internal ModelSelection? AcpAutoCompactionModel =>
        Snapshot is { } snapshot
            && sessionOptionsTarget == (snapshot.ContextRuntimeId, snapshot.Conversation.Id)
            && snapshot.ContextRuntimeId == Next
            && Configuration.Runtime(Next) is { TypeId: RuntimeKind.Acp or RuntimeKind.Devin }
                ? VeluneBindingsMethods.AcpSessionModel(SessionOptions) : null;

    internal AcpConfigOption[] AcpAutoCompactionOptions => AcpAutoCompactionModel != null
        ? [.. SessionOptions.Where(VeluneBindingsMethods.CanBindAcpAutoCompactionOption)] : [];

    internal bool CanEditModelAutoCompaction(string runtimeId) =>
        !closed && InputEditable && !Busy && !Running && !Loading && Next == runtimeId;

    internal async Task<RuntimeInstance?> ReadModelCompactionRuntime(string runtimeId) =>
        await Call(NativeOperation.ConfigurationRead, application =>
        {
            var catalog = HarnessCatalog.Read(application);
            return catalog.Instances()
                .FirstOrDefault(runtime => runtime.Id == runtimeId && runtime.Enabled);
        });

    internal async Task SaveModelAutoCompaction(string runtimeId, ModelSelection model, AutoCompactionSetting? setting)
    {
        if (!CanEditModelAutoCompaction(runtimeId)) throw new InvalidOperationException(L10n.Text("当前模型已不可编辑。"));
        var update = await Call(NativeOperation.ConfigurationWrite,
            application => application.SetRuntimeModelAutoCompaction(runtimeId, model, setting));
        if (closed) return;
        Configuration = Configuration with { Runtimes = update.RuntimeInstances.Where(instance => instance.Enabled).ToArray() };
        Notify();
    }

    internal async void SaveAcpAutoCompaction(string runtimeId, ModelSelection model, AutoCompactionSetting.Acp? setting)
    {
        if (!CanEditModelAutoCompaction(runtimeId)) return;
        if (setting != null && (!Equals(AcpAutoCompactionModel, model) || !AcpAutoCompactionOptions.Any(option =>
            option.Id == setting.OptionId && VeluneBindingsMethods.AcpAutoCompactionAccepts(option, setting.Value)))) return;
        try
        {
            await SaveModelAutoCompaction(runtimeId, model, setting);
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("保存模型自动压缩设置"), failure, Device);
        }
    }
}
