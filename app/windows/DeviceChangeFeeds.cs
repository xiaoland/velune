namespace Velune;

sealed class DeviceChangeFeeds(Core core)
{
    public sealed record Update(bool Initial = false, bool List = false, bool Composer = false,
        ConversationWatch? Watch = null, SnapshotUpdate? Transcript = null, bool Data = false);

    readonly Dictionary<Device, Feed> feeds = [];

    public IDisposable Subscribe(Device device, Func<Update, Task> read,
        bool list = false, bool composer = false, Func<ConversationWatch?>? watch = null, DataTopic? topic = null)
    {
        if (!feeds.TryGetValue(device, out var feed)) feeds.Add(device, feed = new Feed());
        var subscription = new Subscription(feed, read, list, composer, watch, topic);
        feed.Subscriptions.Add(subscription);
        if (!feed.Running)
        {
            feed.Running = true;
            _ = Follow(device, feed);
        }
        return subscription;
    }

    sealed class Feed
    {
        public readonly List<Subscription> Subscriptions = [];
        public bool Running;
    }

    sealed class Subscription(Feed feed, Func<Update, Task> read, bool list,
        bool composer, Func<ConversationWatch?>? watch, DataTopic? topic) : IDisposable
    {
        public bool List => list;
        public bool Composer => composer;
        public ConversationWatch? Watch => watch?.Invoke();
        public DataTopic? Topic => topic;
        public bool Initial = true;
        public bool Disposed;
        Task? reading;
        Update? pending;

        public void Dispose()
        {
            Disposed = true;
            feed.Subscriptions.Remove(this);
        }

        public Task Publish(Update update)
        {
            pending = pending is { } previous
                ? new Update(previous.Initial || update.Initial, previous.List || update.List,
                    previous.Composer || update.Composer, update.Watch ?? previous.Watch,
                    update.Transcript ?? previous.Transcript, previous.Data || update.Data)
                : update;
            return reading is { IsCompleted: false } current ? current : reading = Drain();
        }

        async Task Drain()
        {
            while (!Disposed && pending is { } update)
            {
                pending = null;
                await read(update);
            }
        }
    }

    async Task Follow(Device device, Feed feed)
    {
        ulong list = 0, composer = 0;
        Dictionary<DataTopic, ulong> cursors = [];
        var retry = 250;
        var watchOffset = 0;
        try
        {
            while (feed.Subscriptions.Count > 0)
            {
                try
                {
                    var subscriptions = feed.Subscriptions.ToArray();
                    var targets = subscriptions.Select(subscription => (Subscription: subscription, Watch: subscription.Watch)).ToArray();
                    var uniqueWatches = targets.Where(target => target.Watch != null).Select(target => target.Watch!)
                        .DistinctBy(watch => (watch.RuntimeId, watch.ConversationId, watch.Since.Generation, watch.Since.Sequence))
                        .ToArray();
                    if (watchOffset >= uniqueWatches.Length) watchOffset = 0;
                    var watches = uniqueWatches.Skip(watchOffset).Concat(uniqueWatches.Take(watchOffset)).Take(8).ToArray();
                    if (uniqueWatches.Length > 0) watchOffset = (watchOffset + watches.Length) % uniqueWatches.Length;
                    ulong? sinceList = subscriptions.Any(slot => slot.List) ? list : null;
                    ulong? sinceComposer = subscriptions.Any(slot => slot.Composer) ? composer : null;
                    var topics = subscriptions.Where(slot => slot.Topic.HasValue).Select(slot => slot.Topic!.Value).Distinct()
                        .Select(topic => new DataCursor(topic, cursors.GetValueOrDefault(topic))).ToArray();
                    var notice = await core.Call(device, NativeOperation.ConversationRead,
                        source => source.AwaitChangesWithData(sinceList, sinceComposer, watches, topics, 2_500));
                    retry = 250;
                    List<Task> transcriptDeliveries = [];
                    foreach (var (slot, watch) in targets)
                    {
                        if (slot.Disposed) continue;
                        var changed = watch == null ? null : notice.Conversations.FirstOrDefault(change =>
                            change.RuntimeId == watch.RuntimeId && change.ConversationId == watch.ConversationId &&
                            change.Since.Generation == watch.Since.Generation && change.Since.Sequence == watch.Since.Sequence);
                        var transcript = changed?.Update;
                        var listChanged = slot.List && sinceList != notice.List;
                        var composerChanged = slot.Composer && sinceComposer != notice.Composer;
                        var data = slot.Topic is { } topic && notice.Topics.Any(change => change.Topic == topic);
                        if (slot.Initial || listChanged || composerChanged || transcript != null || data)
                        {
                            var delivery = slot.Publish(new Update(slot.Initial, listChanged, composerChanged, watch, transcript, data));
                            if (transcript != null) transcriptDeliveries.Add(delivery);
                        }
                        slot.Initial = false;
                    }
                    if (sinceList != null) list = notice.List;
                    if (sinceComposer != null) composer = notice.Composer;
                    foreach (var cursor in notice.Topics) cursors[cursor.Topic] = cursor.Cursor;
                    await Task.WhenAll(transcriptDeliveries);
                }
                catch (BindingException.Diagnostic closed) when (closed.failureClass == FailureClass.Closed) { return; }
                catch (Exception)
                {
                    list = composer = 0;
                    cursors.Clear();
                    foreach (var slot in feed.Subscriptions) slot.Initial = true;
                    await Task.Delay(retry);
                    retry = Math.Min(retry * 2, 4_000);
                }
            }
        }
        finally
        {
            feeds.Remove(device);
        }
    }
}
