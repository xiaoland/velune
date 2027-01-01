namespace Velune;

sealed class Listings(Core core)
{
    sealed class Feed
    {
        public Listing Listing = Listing.Loading;
        public readonly List<Action> Followers = [];
        public IDisposable? Subscription;
        public bool Reading;
        public bool Requested;
        public bool NeedsFull;
        public int Writing;
        public int Written;
        public readonly HashSet<string> MarkingRead = [];
        public readonly Dictionary<string, (string NativeID, string Revision)> AttemptedReadReceipts = [];
        public readonly Dictionary<string, ConversationReference> ConflictedDisplayedReads = [];
        public ulong Cursor;
        public bool Read;
    }

    readonly Dictionary<Device, Feed> feeds = [];

    public event Action<Device, Listing, FinishedTurn[], bool>? Polled;

    public Listing Of(Device device) => feeds.TryGetValue(device, out var feed) ? feed.Listing : Listing.Loading;

    public void Follow(Device device, Action changed)
    {
        if (!feeds.TryGetValue(device, out var feed))
        {
            feed = new Feed();
            feeds[device] = feed;
        }
        feed.Followers.Add(changed);
        if (feed.Followers.Count == 1)
        {
            feed.Subscription = core.Changes.Subscribe(device, update =>
            {
                Request(device, feed, update.Initial);
                return Task.CompletedTask;
            }, list: true);
        }
    }

    public void Leave(Device device, Action changed)
    {
        if (!feeds.TryGetValue(device, out var feed))
        {
            return;
        }
        feed.Followers.Remove(changed);
        if (feed.Followers.Count == 0)
        {
            feed.Subscription?.Dispose();
            feeds.Remove(device);
        }
    }

    public void Reread(Device device)
    {
        if (feeds.TryGetValue(device, out var feed))
        {
            Request(device, feed, full: true);
        }
    }

    public void Notify(Device device)
    {
        if (feeds.TryGetValue(device, out var feed))
        {
            foreach (var changed in feed.Followers.ToList())
            {
                changed();
            }
        }
    }


    void Request(Device device, Feed feed, bool full)
    {
        feed.Requested = true;
        feed.NeedsFull |= full;
        if (!feed.Reading && feed.Writing == 0 && feed.Followers.Count > 0) _ = Read(device, feed);
    }

    async Task Read(Device device, Feed feed)
    {
        feed.Reading = true;
        try
        {
            while (feed.Requested && feed.Writing == 0 && feed.Followers.Count > 0)
            {
                var full = feed.NeedsFull;
                feed.Requested = feed.NeedsFull = false;
                var changes = feed.Written;
                var cursor = feed.Cursor;
                var configuration = feed.Listing.Configuration;
                try
                {
                    var (list, activity, devices) = await core.Call(device, NativeOperation.ConfigurationRead, application =>
                    {
                        var indexed = full ? null : application.ReadIndexedConversationDirectory();
                        var list = indexed switch
                        {
                            IndexedDirectory.Complete complete => complete.Snapshot,
                            IndexedDirectory.Partial directory when directory.Snapshot.Conversations.Any() => directory.Snapshot,
                            _ => application.List(),
                        };
                        var activity = application.ConversationActivity(cursor);
                        var projection = full || !configuration.SameRuntimes(list.RuntimeInstances.Where(instance => instance.Enabled).ToArray())
                            ? Listing.ReadCatalog(application, device) : configuration.Catalog;
                        return (list, activity, projection);
                    });
                    if (feed.Followers.Count == 0) return;
                    if (feed.Writing > 0 || feed.Written != changes)
                    {
                        feed.Requested = true;
                        feed.NeedsFull |= full;
                        continue;
                    }
                    feed.Cursor = activity.Cursor;
                    feed.Listing = Listing.From(list, activity.Sessions, devices);
                    Problems.ReconcileList(device, feed.Listing);
                    Problems.Recovered(Problems.Key("list", device));
                    var first = !feed.Read;
                    feed.Read = true;
                    Notify(device);
                    Polled?.Invoke(device, feed.Listing, activity.Finished, first);
                }
                catch (Exception failure)
                {
                    if (feed.Followers.Count == 0) return;
                    feed.Listing = feed.Listing.Failed();
                    Problems.Failing(Problems.Key("list", device), L10n.Text("读取会话列表"), failure, device);
                    Notify(device);
                }
            }
        }
        finally { feed.Reading = false; }
    }

    public async void Change(Device device, string source, NativeOperation operation, Func<VeluneApplication, ConfigurationSnapshot> work)
    {
        if (!feeds.TryGetValue(device, out var feed))
        {
            return;
        }
        feed.Writing++;
        try
        {
            var list = await core.Call(device, operation, work);
            feed.Listing = Listing.From(list, [.. feed.Listing.Active.Values], feed.Listing.Configuration.Catalog);
        }
        catch (Exception failure)
        {
            Problems.Report(source, failure, device);
        }
        FinishWrite(device, feed);
        Notify(device);
    }

    public async void Manage(Device device, string source, Func<VeluneApplication, ConversationManagementFeedback> work, Action? completed = null)
    {
        if (!feeds.TryGetValue(device, out var feed)) return;
        feed.Writing++;
        try
        {
            var feedback = await core.Call(device, NativeOperation.ConversationWrite, work);
            if (feedback.Snapshot is { } snapshot)
                feed.Listing = Listing.From(snapshot, [.. feed.Listing.Active.Values], feed.Listing.Configuration.Catalog);
            if (feedback.Complete) completed?.Invoke();
            if (feedback.Issues.Length != 0)
                Problems.Report(source, new InvalidOperationException(string.Join("\n", feedback.Issues)), device);
        }
        catch (Exception failure) { Problems.Report(source, failure, device); }
        FinishWrite(device, feed);
        Notify(device);
    }

    public async void Write(Device device, string source, NativeOperation operation, Action<VeluneApplication> work)
    {
        if (!feeds.TryGetValue(device, out var feed))
        {
            return;
        }
        feed.Writing++;
        try
        {
            await core.Call(device, operation, work);
        }
        catch (Exception failure)
        {
            Problems.Report(source, failure, device);
        }
        FinishWrite(device, feed);
    }

    public async void MarkRead(Device device, ConversationReference reference)
    {
        var id = reference.ConversationId;
        if (!feeds.TryGetValue(device, out var feed) || feed.ConflictedDisplayedReads.GetValueOrDefault(id) == reference)
        {
            return;
        }
        var receipt = reference.NativeReadState;
        if (receipt is not null && feed.AttemptedReadReceipts.TryGetValue(id, out var attempted)
            && attempted == (receipt.ConversationId, receipt.Revision)) return;
        if (!feed.MarkingRead.Add(id)) return;
        if (receipt is not null) feed.AttemptedReadReceipts[id] = (receipt.ConversationId, receipt.Revision);
        feed.Writing++;
        var displayedActivityConflict = false;
        try
        {
            var outcome = await core.Call(device, NativeOperation.ConversationWrite, application => application.OrganizeConversations([reference], new ConversationOrganizationChange.MarkRead()));
            if (outcome.Items.FirstOrDefault() is { } item && ConversationManagementFeedback.ItemFailure(item.Status) is { } problem) throw problem;
            if (outcome.Listing is ConversationListing.Failed(var failure))
                Problems.Report(L10n.Text("刷新会话列表"), ConversationManagementFeedback.Error(failure), device);
            if (outcome.Listing is ConversationListing.Refreshed(var updated))
                feed.Listing = Listing.From(updated, [.. feed.Listing.Active.Values], feed.Listing.Configuration.Catalog);
            feed.ConflictedDisplayedReads.Remove(id);
        }
        catch (Exception failure)
        {
            displayedActivityConflict = ConversationRead.IsDisplayedActivityConflict(failure);
            if (displayedActivityConflict) feed.ConflictedDisplayedReads[id] = reference;
            if (failure is not BindingException.Diagnostic { code: "read_state_conflict" or "runtime_operation_indeterminate" })
                feed.AttemptedReadReceipts.Remove(id);
            if (!displayedActivityConflict) Problems.Report(L10n.Text("标为已读"), failure, device);
        }
        FinishWrite(device, feed, refresh: !displayedActivityConflict);
        feed.MarkingRead.Remove(id);
        Notify(device);
    }

    void FinishWrite(Device device, Feed feed, bool refresh = true)
    {
        feed.Writing--;
        if (refresh) feed.Written++;
        if (refresh || feed.Requested) Request(device, feed, full: false);
    }

    public bool MarkingRead(Device device, string id) => feeds.TryGetValue(device, out var feed) && feed.MarkingRead.Contains(id);
}
