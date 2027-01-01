namespace Velune;

sealed partial class Conversation
{
    string? historyPageFailure;

    public bool HasOlderHistory => Snapshot?.OlderCursor != null;
    public bool RefreshHistoryRequired { get; private set; }
    public bool ReadingHistoryPage { get; private set; }
    public string? HistoryPageFailure => historyPageFailure;

    public Task<bool> LoadOlderHistory() => Snapshot?.OlderCursor is { } cursor && !RefreshHistoryRequired
        ? ReadHistoryPage(cursor) : Task.FromResult(false);

    public Task<bool> RefreshHistory() => ReadHistoryPage(null, refreshSource: true);

    bool StillReadingBoundary(DeliveredSnapshot? requestedFrom, string? before) =>
        before == null ? ReferenceEquals(Snapshot, requestedFrom)
            : Snapshot is { } current && requestedFrom != null && current.OlderCursor == before
                && SharesDeliveryGeneration(current, requestedFrom);

    async Task<bool> ReadHistoryPage(string? before, bool refreshSource = false)
    {
        if (closed || ReadingHistoryPage) return false;
        var requestedFrom = Snapshot;
        var target = Target;
        ReadingHistoryPage = true;
        Notify();
        try
        {
            var snapshot = await Call(NativeOperation.ConversationRead, application =>
            {
                if (refreshSource)
                    return application.OpenConversation(target.RuntimeID, target.ConversationID).Snapshot;
                var page = application.ReadConversationTranscriptWindow(target.RuntimeID, target.ConversationID, before);
                return page?.Snapshot ?? (before == null
                    ? application.ReadConversation(target.RuntimeID, target.ConversationID).Snapshot
                    : null);
            });
            if (closed || !StillReadingBoundary(requestedFrom, before)) return false;

            if (snapshot == null || snapshot.Conversation.Id != target.ConversationID ||
                before != null && snapshot.OlderCursor == before)
            {
                RefreshHistoryRequired = before != null;
                throw new InvalidOperationException(before == null ? L10n.Text("设备没有返回会话。") : L10n.Text("会话历史已变化，请刷新后继续阅读。"));
            }
            if (!Merge(snapshot, requestedFrom)) return false;
            historyPageFailure = null;
            RefreshHistoryRequired = false;
            Problems.Recovered(ReadKey);
            return true;
        }
        catch (Exception failure)
        {
            if (!closed && StillReadingBoundary(requestedFrom, before))
            {
                historyPageFailure = Core.Describe(failure);
                RefreshHistoryRequired |= before != null && failure is BindingException.Diagnostic { failureClass: FailureClass.Stale };
                Problems.Failing(ReadKey, L10n.Text("读取会话「{value}」", Title), failure, Device);
            }
            return false;
        }
        finally
        {
            ReadingHistoryPage = false;
            Loading = false;
            if (!closed) Notify();
        }
    }
}
