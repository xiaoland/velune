using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Velune;

sealed partial class Conversation
{
    ComposerInput? composerInput;
    string? composerOwner;
    string? intentOwner;
    sealed record PendingComposerCreation(string InputId, string OwnerId, string RuntimeId, string ConversationId, ComposerTargetChoices Choices);
    PendingComposerCreation? pendingCreation;
    string? handedOffDraftCache;
    ulong? composerDirectoryRevision;
    ulong? composerBaseline;
    ComposerTargetChoices? composerTargetChoices;
    PreparedComposerTarget? preparedComposerTarget;
    ulong? composerTargetRevision, composerTargetBaseline;
    ulong composerTargetVersion;
    bool composerTargetDirty, composerTargetLoaded, composerCacheBlocked;
    bool composerCacheSaved = true;
    bool composerReadRequired = true;
    bool composerLoaded, composerDirty, composerSaving, composerPolling, receivingComposer, composerUnbound, composerRestored;
    ulong? composerBindingRevision, composerBindingBaseline;
    string? composerFailure;
    void ApplyComposerPermissionFailure(Exception failure)
    {
        var code = (failure as BindingException.Diagnostic)?.code;
        if (code != "cohub_runtime_offline" && code?.StartsWith("cohub_capabilities_", StringComparison.Ordinal) != true) return;
        preparedComposerTarget = null;
        composerReadRequired = true;
        composerFailure = Core.Describe(failure);
    }
    public ulong ComposerVersion { get; private set; }
    public string ComposerText => composerText;
    public string? AttachmentDeliveryIssue => Attached.FirstOrDefault(item => item.Content?.DeliveryIssue != null) is { } file
        ? L10n.Text("{0}：{1}", file.Name, L10n.Diagnostic(file.Content!.DeliveryIssue!)) : null;
    public string? ComposerIssue
    {
        get
        {
            if (composerTargetDirty && composerTargetBaseline != composerTargetRevision) return L10n.Text("配置已在另一端更新，请重新选择以采用当前配置");
            if (composerFailure != null) return composerFailure;
            if (intentOwner != null && intentOwner != composerOwner) return L10n.Text("所选代理位于另一设备，输入已保留");
            if (!composerLoaded) return L10n.Text("正在恢复输入");
            if (ProjectIssue is { } issue) return issue;
            return Next.Length > 0 && composerTargetLoaded && NextTurn is { ChosenModelUnavailable: false, EffortReady: false }
                ? EffortUnavailableMessage(NextCatalog) : null;
        }
    }
    public static string EffortUnavailableMessage(Catalog? catalog) => catalog switch
    {
        { Failure.Length: > 0 } => L10n.Text("无法确认推理强度，请在模型菜单中重新读取模型。"),
        { Loading: false } => L10n.Text("无法确认推理强度，请在模型菜单中选择具体模型。"),
        _ => L10n.Text("正在确认推理强度…"),
    };

    public bool ComposerReady => ProjectIssue == null && AttachmentDeliveryIssue == null && composerLoaded && composerTargetLoaded
        && PreparedNextTurn() is { ChosenModelUnavailable: false, EffortReady: true }
        && composerFailure == null && pendingCreation == null && !composerUnbound && !composerSaving
        && (intentOwner == null || intentOwner == composerOwner)
        && Configuration.Runtimes.Any(runtime => runtime.Id == Next && runtime.Enabled);
    string ComposerCachePath => ComposerCachePathFor(Target.Unsent ? Target.ComposerIdentity : "conversation:" + Target.ConversationID);
    string ComposerCachePathFor(string context) => Path.Combine(core.Home, "composer-cache", Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(Device.PeerId + "/" + context))) + ".json");
    sealed record CachedComposer(int Schema, ComposerInput? Input, bool Pending, ulong? Baseline, string? Owner, ulong? DirectoryRevision, PendingComposerCreation? Creation, bool Unbound, ulong? BindingRevision, ulong? BindingBaseline, ComposerTargetChoices? TargetChoices, ulong? TargetRevision, bool TargetPending, ulong? TargetBaseline);
    static readonly JsonSerializerOptions ComposerJson = new() { Converters = { new ComposerModelJson() } };

    sealed class ComposerModelJson : JsonConverter<ModelSelection>
    {
        public override ModelSelection Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        {
            using var document = JsonDocument.ParseValue(ref reader);
            var value = document.RootElement;
            return value.GetProperty("kind").GetString() switch
            {
                "managed" => new ModelSelection.Managed(value.GetProperty("key").GetString()!),
                "native" => new ModelSelection.Native(value.GetProperty("provider").ValueKind == JsonValueKind.Null ? null : value.GetProperty("provider").GetString(), value.GetProperty("model").GetString()!),
                _ => throw new JsonException(L10n.Text("无法识别本机输入的模型选择，原数据已保留")),
            };
        }
        public override void Write(Utf8JsonWriter writer, ModelSelection value, JsonSerializerOptions options)
        {
            writer.WriteStartObject();
            if (value is ModelSelection.Managed managed) { writer.WriteString("kind", "managed"); writer.WriteString("key", managed.ModelRecordKey); }
            else if (value is ModelSelection.Native native) { writer.WriteString("kind", "native"); writer.WriteString("provider", native.ProviderId); writer.WriteString("model", native.ModelId); }
            writer.WriteEndObject();
        }
    }
    void RestoreComposerCache()
    {
        try
        {
            var cache = ComposerCachePath;
            var legacy = ComposerCachePathFor("newConversation");
            var recovering = Target.DraftId == Guid.Empty && !File.Exists(cache) && File.Exists(legacy);
            if (!File.Exists(recovering ? legacy : cache)) return;
            using var document = JsonDocument.Parse(File.ReadAllText(recovering ? legacy : cache));
            if (document.RootElement.GetProperty("Schema").GetInt32() != 2)
                throw new JsonException(L10n.Text("本机输入需要显式迁移，原文件已保留"));
            var saved = JsonSerializer.Deserialize<CachedComposer>(document.RootElement.GetRawText(), ComposerJson)
                ?? throw new JsonException(L10n.Text("无法读取本机输入，原文件已保留"));
            if (recovering && saved.Creation == null)
            {
                var copy = saved is { Pending: true, Input: { } legacyInput }
                    ? new ComposerInput(Guid.NewGuid().ToString(), 0, legacyInput.Content) : null;
                var pendingChoices = saved.TargetPending ? saved.TargetChoices : null;
                saved = new CachedComposer(2, copy, copy != null, null, null, null, null, copy != null,
                    null, null, pendingChoices, null, pendingChoices != null, null);
            }
            composerDirty = saved.Pending; composerBaseline = saved.Baseline; composerOwner = saved.Owner; composerDirectoryRevision = saved.DirectoryRevision; pendingCreation = saved.Creation; composerUnbound = saved.Unbound; composerRestored = true; composerBindingRevision = saved.BindingRevision; composerBindingBaseline = saved.BindingBaseline;
            composerTargetDirty = saved.TargetPending; composerTargetBaseline = saved.TargetBaseline; composerTargetRevision = saved.TargetRevision;
            if (saved.Input is { } input) ReceiveComposer(input);
            if (saved.TargetChoices is { } choices) ReceiveTargetChoices(choices);
            if (recovering) CacheComposer();
        }
        catch (Exception failure)
        {
            composerCacheBlocked = true; composerFailure = Core.Describe(failure);
            Problems.Report(L10n.Text("恢复本机输入"), failure, Device);
        }
    }
    void CacheComposer()
    {
        composerCacheSaved = false;
        if (composerDirty && composerInput == null)
        {
            composerInput = new(Guid.NewGuid().ToString(), 0, ComposerContent());
            composerUnbound = true;
            composerBindingBaseline = composerBindingRevision;
        }
        if (composerCacheBlocked) throw new InvalidOperationException(L10n.Text("本机输入需要显式迁移，原文件已保留"));
        Directory.CreateDirectory(Path.GetDirectoryName(ComposerCachePath)!);
        var temporary = ComposerCachePath + ".tmp";
        var input = composerInput is { } current ? current with { Content = ComposerContent() } : null;
        var saved = new CachedComposer(2, input, composerDirty, composerBaseline, composerOwner, composerDirectoryRevision, pendingCreation, composerUnbound, composerBindingRevision, composerBindingBaseline, ComposerTargetContent(), composerTargetRevision, composerTargetDirty, composerTargetBaseline);
        File.WriteAllText(temporary, JsonSerializer.Serialize(saved, ComposerJson));
        File.Move(temporary, ComposerCachePath, true);
        composerCacheSaved = true;
    }

    public bool FlushComposerCache() => composerCacheSaved || TryCacheComposer(L10n.Text("保存输入"));

    public bool HasHandedOffDraftCache => handedOffDraftCache != null;
    public void RetireHandedOffDraftCache()
    {
        if (handedOffDraftCache is not { } path) return;
        try { File.Delete(path); handedOffDraftCache = null; }
        catch (IOException failure) { Problems.Report(L10n.Text("清理已交接的草稿缓存"), failure, Device); }
        catch (UnauthorizedAccessException failure) { Problems.Report(L10n.Text("清理已交接的草稿缓存"), failure, Device); }
    }

    bool TryCacheComposer(string operation)
    {
        try
        {
            CacheComposer();
            return true;
        }
        catch (Exception failure)
        {
            composerFailure = Core.Describe(failure);
            Problems.Report(operation, failure, Device);
            return false;
        }
    }
    ComposerInputContent ComposerContent() => new(composerText,
        [.. Attached.Select(attachment => attachment.Content ?? throw new InvalidOperationException(L10n.Text("附件尚未同步，请重新添加该附件")))]);

    ComposerTargetChoices ComposerTargetContent()
    {
        var runtime = intentRuntime;
        return VeluneApplicationApiMethods.NormalizeComposerTargetChoices(new(runtime, runtime == null ? null : intentOwner ?? composerOwner,
            [.. (composerTargetChoices?.Choices.Where(choice => choice.OwnerId != composerOwner && choice.OwnerId.Length > 0) ?? []).Concat(intent.OrderBy(entry => entry.Key, StringComparer.Ordinal).Select(entry => new ComposerRuntimeChoice(composerOwner ?? "", entry.Key, entry.Value)))], composerTargetChoices?.ChoiceEdited ?? false));
    }
    ComposerContextKey ComposerContext() => VeluneApplicationApiMethods.ComposerContextKey(composerOwner, Target.ComposerIdentity)
        ?? throw new InvalidOperationException(L10n.Text("输入来源尚未恢复"));
    static bool SameComposerValue<T>(T left, T right) => JsonSerializer.Serialize(left, ComposerJson) == JsonSerializer.Serialize(right, ComposerJson);

    void ReceiveComposer(ComposerInput input)
    {
        receivingComposer = true;
        composerInput = input; composerText = input.Content.Text;
        Attached.Clear(); Attached.AddRange(input.Content.Attachments.Select(file => new Attachment("composer:" + file.Id, file.Name, imageExtensions.Contains(Path.GetExtension(file.Name).ToLowerInvariant()), file)));
        receivingComposer = false; ComposerVersion++; Notify();
    }
    void ReceiveTargetChoices(ComposerTargetChoices choices)
    {
        choices = VeluneApplicationApiMethods.NormalizeComposerTargetChoices(choices);
        composerTargetChoices = choices;
        intentRuntime = choices.RuntimeId; intentOwner = choices.RuntimeOwnerId;
        nextChosen = intentRuntime != null;
        if (intentRuntime != null)
        {
            Next = intentRuntime;
            if (Target.Unsent) Target = Target with { RuntimeID = intentRuntime };
        }
        else if (preparedComposerTarget is { } prepared) Next = prepared.DefaultRuntimeId;
        else if (Snapshot != null) FollowCurrentRuntime();
        else Next = DefaultNewComposerRuntime();
        intent.Clear(); foreach (var choice in choices.Choices.Where(choice => choice.OwnerId == composerOwner || composerOwner == null && choice.OwnerId.Length == 0)) intent[choice.RuntimeId] = choice.Choice;
        Notify(); LoadCatalog(Next, false);
    }
    void ReceiveTarget(ComposerTarget target)
    {
        composerTargetRevision = target.Revision; composerTargetLoaded = true;
        ReceiveTargetChoices(target.Choices);
    }
    string DefaultNewComposerRuntime() => ExecutionAgents.Any(runtime => runtime.Id == Target.RuntimeID)
        ? Target.RuntimeID
        : ExecutionAgents.FirstOrDefault()?.Id ?? Configuration.Runtimes.FirstOrDefault()?.Id ?? "";

    ComposerTargetRequest ComposerTargetRequest() => Target.Unsent
        ? new(DefaultNewComposerRuntime(), Target.ComposerIdentity)
        : new(Snapshot?.Conversation.RuntimeId ?? Target.RuntimeID, Target.ConversationID);
    NextTurn? PreparedNextTurn()
    {
        if (preparedComposerTarget is not { } prepared || prepared.Request != ComposerTargetRequest()
            || Snapshot is { } snapshot && prepared.DefaultRuntimeId != snapshot.ContextRuntimeId) return null;
        return VeluneApplicationApiMethods.PrepareComposerPlan(prepared, ComposerTargetContent(),
            NextCatalog is { Loading: false, Failure: "" } catalog ? catalog.Observation : null, false)?.Next;
    }
    bool ComposerChanged()
    {
        if (receivingComposer) return true;
        if (!composerDirty) composerBaseline = composerInput?.Revision;
        composerDirty = true;
        return TryCacheComposer(L10n.Text("保存输入"));
    }
    void ComposerTargetChanged()
    {
        composerTargetVersion++;
        if (!composerTargetDirty || composerTargetBaseline != composerTargetRevision) composerTargetBaseline = composerTargetRevision;
        composerTargetDirty = true;
        composerTargetChoices = (composerTargetChoices ?? new(null, null, [], false)) with { ChoiceEdited = true };
        composerTargetChoices = ComposerTargetContent();
        TryCacheComposer(L10n.Text("保存发送目标"));
    }
    async Task<bool> PrepareComposerSubmission()
    {
        try { await FlushComposer(); return true; }
        catch (Exception failure)
        {
            composerFailure = Core.Describe(failure); composerReadRequired = true;
            Problems.Report(L10n.Text("同步输入"), failure, Device); Notify(); return false;
        }
    }
    async Task FlushComposer()
    {
        if (!composerLoaded || composerSaving) return;
        composerSaving = true;
        try
        {
            while (composerDirty && composerInput is { } input)
            {
                var content = ComposerContent();
                var update = await Call(NativeOperation.ConversationWrite, application => application.ManageComposerInputs(new ComposerInputOperation.Save(input.Id, composerBaseline == 0 ? null : composerBaseline, content)));
                var saved = update.State?.Inputs.FirstOrDefault(candidate => candidate.Id == input.Id) ?? throw new InvalidOperationException(L10n.Text("设备没有返回输入"));
                composerInput = saved; composerBaseline = saved.Revision;
                if (SameComposerValue(ComposerContent(), content)) { composerDirty = false; composerBaseline = null; }
                CacheComposer();
            }
            if (composerUnbound && composerInput is { } fresh && composerOwner != null)
            {
                await Call(NativeOperation.ConversationWrite, application => application.ManageComposerInputs(new ComposerInputOperation.Bind(ComposerContext(), fresh.Id, composerBindingBaseline)));
                composerUnbound = false; composerBindingBaseline = null; CacheComposer();
            }
            await FlushComposerTarget(ComposerContext());
        }
        finally { composerSaving = false; ResumeComposerRead(); }
    }
    async Task FlushComposerTarget(ComposerContextKey context)
    {
        while (composerTargetDirty)
        {
            var choices = ComposerTargetContent();
            var update = await Call(NativeOperation.ConversationWrite, application => application.ManageComposerInputs(new ComposerInputOperation.SaveTarget(context, composerTargetBaseline, choices)));
            var saved = update.State?.Targets.FirstOrDefault(candidate => candidate.Context == context) ?? throw new InvalidOperationException(L10n.Text("设备没有返回发送目标"));
            composerTargetRevision = saved.Revision; composerTargetBaseline = saved.Revision; composerTargetLoaded = true;
            if (SameComposerValue(ComposerTargetContent(), choices))
            {
                composerTargetChoices = saved.Choices; composerTargetDirty = false; composerTargetBaseline = null;
            }
            CacheComposer();
        }
    }
    async Task CompleteCreation(DeliveredSnapshot? createdSnapshot = null)
    {
        if (pendingCreation is not { } creation) return;
        if (creation.OwnerId != composerOwner) throw new InvalidOperationException(L10n.Text("新会话的执行来源不可用，输入已保留"));
        var oldPath = ComposerCachePath;
        var destination = createdSnapshot;
        if (Target.Unsent)
        {
            if (destination == null)
            {
                var read = await Call(NativeOperation.ConversationRead, application => application.ReadConversation(creation.RuntimeId, creation.ConversationId));
                if (closed) return;
                destination = read.Snapshot ?? throw new InvalidOperationException(L10n.Text("设备没有返回新会话"));
            }
            await FlushComposerTarget(ComposerContext());
        }
        var targetVersion = composerTargetVersion;
        var context = new ComposerContextKey.Conversation(creation.OwnerId, creation.ConversationId);
        var choices = creation.Choices with { RuntimeId = creation.RuntimeId, RuntimeOwnerId = creation.OwnerId };
        var promotion = new ComposerPromotion(creation.InputId, creation.OwnerId, creation.ConversationId, creation.RuntimeId, choices, null);
        var promoted = await Call(NativeOperation.ConversationWrite, application => application.PromoteComposerInput(promotion, composerDirectoryRevision));
        var target = promoted.State?.Targets.FirstOrDefault(candidate => candidate.Context == context) ?? throw new InvalidOperationException(L10n.Text("设备没有返回新会话的发送目标"));
        if (destination != null && !Merge(destination, requestedFrom: null) && Snapshot?.Conversation.Id != creation.ConversationId) return;
        pendingCreation = null; composerDirectoryRevision = null;
        if (composerTargetVersion == targetVersion && !composerTargetDirty) ReceiveTarget(target);
        else
        {
            composerTargetRevision = target.Revision; composerTargetLoaded = true;
            composerTargetBaseline = SameComposerValue(target.Choices, VeluneApplicationApiMethods.NormalizeComposerTargetChoices(choices)) ? target.Revision : null;
        }
        CacheComposer();
        if (oldPath != ComposerCachePath) handedOffDraftCache = oldPath;
    }
    void ObserveComposerTarget(ComposerTarget target)
    {
        composerTargetRevision = target.Revision;
        if (composerTargetDirty && SameComposerValue(ComposerTargetContent(), VeluneApplicationApiMethods.NormalizeComposerTargetChoices(target.Choices)))
        {
            composerTargetDirty = false; composerTargetBaseline = null;
        }
        if (!composerTargetDirty) ReceiveTarget(target);
    }
    Task? composerPoll;
    bool composerReadRequested;

    void ComposerChangedOnHost()
    {
        composerReadRequested = true;
        ResumeComposerRead();
    }

    void ResumeComposerRead()
    {
        if (composerReadRequested && !Busy && !composerSaving && visible) _ = PollComposer();
    }

    Task PollComposer() => composerPoll is { IsCompleted: false } pending ? pending : composerPoll = ReadPendingComposer();

    async Task ReadPendingComposer()
    {
        do
        {
            if (closed || Busy || composerSaving || (!Target.Unsent && Snapshot == null)) return;
            composerReadRequested = false;
            await ReadComposer();
        } while (composerReadRequested);
    }

    async Task ReadComposer()
    {
        if (closed || Busy || composerPolling || composerSaving || composerCacheBlocked) return;
        if (!Target.Unsent && Snapshot == null) return;
        composerPolling = true;
        try
        {
            composerOwner ??= await Call(NativeOperation.ConversationRead, application => application.ComposerOwnerId());
            await CompleteCreation();
            var request = ComposerTargetRequest();
            var context = ComposerContext();
            var baseline = composerDirectoryRevision ?? 0;
            var update = await Call(NativeOperation.ConversationRead, application => application.ManageComposerInputs(new ComposerInputOperation.Read(composerReadRequired ? null : composerDirectoryRevision)));
            if (closed || request != ComposerTargetRequest()) return;
            composerReadRequired = false;
            if (update.State is { } state)
            {
                var creation = state.Creations.FirstOrDefault(creation => creation.InputId == composerInput?.Id && creation.OwnerId == composerOwner && creation.Revision > baseline && state.Bindings.Any(binding => binding.InputId == creation.InputId && binding.Context == new ComposerContextKey.Conversation(composerOwner, creation.ConversationId)));
                if (Target.Unsent && creation != null)
                {
                    composerLoaded = false; Notify();
                    var oldPath = ComposerCachePath;
                    var requestedFrom = Snapshot;
                    var created = await Call(NativeOperation.ConversationRead, application => application.ReadConversation(creation.RuntimeId, creation.ConversationId));
                    if (closed) return;
                    await FlushComposerTarget(context);
                    if (!Merge(created.Snapshot ?? throw new InvalidOperationException(L10n.Text("设备没有返回新会话")), requestedFrom)) return;
                    composerTargetLoaded = false; composerTargetRevision = null; preparedComposerTarget = null;
                    CacheComposer();
                    if (oldPath != ComposerCachePath) handedOffDraftCache = oldPath;
                    return;
                }
                if (!state.Bindings.Any(binding => binding.Context == context))
                {
                    if (Target.DraftId == Guid.Empty)
                    {
                        var legacy = new ComposerContextKey.NewConversation();
                        if (composerInput == null)
                        {
                            var legacyBinding = state.Bindings.FirstOrDefault(binding => binding.Context == legacy);
                            var legacyInput = state.Inputs.FirstOrDefault(input => input.Id == legacyBinding?.InputId);
                            if (legacyInput != null)
                            {
                                ReceiveComposer(new ComposerInput(Guid.NewGuid().ToString(), 0, legacyInput.Content));
                                composerDirty = composerUnbound = true;
                            }
                        }
                        if (!composerTargetDirty && state.Targets.FirstOrDefault(target => target.Context == legacy)?.Choices is { ChoiceEdited: true } legacyChoices)
                        {
                            ReceiveTargetChoices(legacyChoices);
                            composerTargetDirty = true;
                        }
                        CacheComposer();
                    }
                    var unsaved = composerUnbound && composerInput is { Revision: 0 } ? composerInput : null;
                    ComposerInputContent seed = unsaved == null ? new("", []) : ComposerContent();
                    var inputId = unsaved?.Id ?? Guid.NewGuid().ToString();
                    var ensured = await Call(NativeOperation.ConversationWrite, application => application.ManageComposerInputs(new ComposerInputOperation.Ensure(context, inputId, seed)));
                    if (closed || request != ComposerTargetRequest()) return;
                    state = ensured.State ?? throw new InvalidOperationException(L10n.Text("设备没有返回输入目录"));
                }
                composerDirectoryRevision = state.Revision;
                var binding = state.Bindings.First(binding => binding.Context == context);
                var id = binding.InputId; composerBindingRevision = binding.Revision;
                if (composerUnbound && id == composerInput?.Id) { composerUnbound = false; composerBindingBaseline = null; }
                else if (composerUnbound && !composerRestored && composerInput?.Revision == 0) composerBindingBaseline = binding.Revision;
                if (composerInput is { } local && state.Inputs.FirstOrDefault(input => input.Id == local.Id) is { } shared && composerDirty && SameComposerValue(ComposerContent(), shared.Content))
                {
                    composerInput = shared; composerDirty = false; composerBaseline = null;
                }
                if (!composerDirty && !composerUnbound) ReceiveComposer(state.Inputs.First(input => input.Id == id));
                if (state.Targets.FirstOrDefault(target => target.Context == context) is { } target) ObserveComposerTarget(target);
            }
            composerLoaded = true;
            await FlushComposer();
            if (closed) return;
            CacheComposer();
            request = ComposerTargetRequest();
            var canPrepare = !Target.Unsent || intentRuntime != null
                || Configuration.Runtimes.Any(runtime => runtime.Enabled && runtime.Id == request.RuntimeId);
            if (canPrepare)
            {
                var overlay = composerTargetDirty ? ComposerTargetContent() : null;
                var prepared = await Call(NativeOperation.ConversationWrite, application => application.PrepareComposerTarget(request, overlay));
                if (closed || request != ComposerTargetRequest()) return;
                if (prepared.OwnerId != composerOwner) throw new InvalidOperationException(L10n.Text("执行端身份已改变，请重新打开会话，输入已保留"));
                var revisionChanged = composerTargetRevision != prepared.Target.Revision;
                preparedComposerTarget = prepared;
                ObserveComposerTarget(prepared.Target);
                if (revisionChanged) CacheComposer();
            }
            else
            {
                preparedComposerTarget = null;
                Next = request.RuntimeId;
            }
            composerFailure = null;
            Problems.Recovered("composer:" + ComposerCachePath);
        }
        catch (Exception failure)
        {
            preparedComposerTarget = null;
            composerReadRequired = true;
            composerFailure = Core.Describe(failure);
            Problems.Failing("composer:" + ComposerCachePath, L10n.Text("接续输入"), failure, Device);
        }
        finally { composerPolling = false; if (!closed) Notify(); }
    }
}
