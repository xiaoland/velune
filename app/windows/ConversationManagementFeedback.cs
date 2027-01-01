namespace Velune;

sealed record ConversationManagementFeedback(ConfigurationSnapshot? Snapshot, bool Complete, string[] Issues)
{
    static string Describe(Failure failure) => $"{failure.Message} [{failure.Phase}: {failure.Code}]";
    static string NotAttempted => L10n.Text("此会话尚未处理");

    public static Exception? ItemFailure(OrganizationItemStatus status) => status switch
    {
        OrganizationItemStatus.Applied => null,
        OrganizationItemStatus.Rejected(var failure) => Error(failure),
        OrganizationItemStatus.Unknown(var failure) => Error(failure),
        OrganizationItemStatus.Partial(_, var pending) => Error(pending),
        _ => new InvalidOperationException(NotAttempted),
    };

    public static Exception Error(Failure failure) => new BindingException.Diagnostic(
        failure.Message, failure.Code, failure.Phase, "", null, failure.FailureClass, VeluneBindingsMethods.FailureUserFacing(failure));

    public static ConversationManagementFeedback From(OrganizationReceipt receipt)
    {
        var issues = new List<string>();
        foreach (var item in receipt.Items)
        {
            var detail = item.Status switch
            {
                OrganizationItemStatus.Partial(_, var pending) => L10n.Text("原生变更已生效，本地写入待完成") + " · " + Describe(pending),
                _ => ItemFailure(item.Status) is { } problem ? Core.Describe(problem) : null,
            };
            if (detail is not null) issues.Add($"{item.ConversationId} · {detail}");
        }
        return FromListing(receipt.Listing, issues.Count == 0, issues);
    }

    public static ConversationManagementFeedback From(ConversationRenameReceipt receipt)
    {
        List<string> issues = receipt.Effect switch
        {
            ConversationRenameEffect.Rejected(var failure) => [Describe(failure)],
            ConversationRenameEffect.Unknown(var failure) => [Describe(failure)],
            _ => [],
        };
        return FromListing(receipt.Listing, receipt.Effect is ConversationRenameEffect.Applied, issues);
    }

    public static ConversationManagementFeedback From(ConversationDeletionReceipt receipt)
    {
        var issues = new List<string>();
        foreach (var segment in receipt.Segments)
        {
            var detail = segment.Status switch
            {
                SegmentEffect.Deleted => null,
                SegmentEffect.Rejected(var failure) => Describe(failure),
                SegmentEffect.Unknown(var failure) => Describe(failure),
                SegmentEffect.Partial(var pending) => L10n.Text("删除已获回执，目录待确认") + " · " + Describe(pending),
                _ => NotAttempted,
            };
            if (detail is not null) issues.Add($"{segment.ConversationId} · {detail}");
        }
        var complete = receipt.Association switch
        {
            DeletionAssociation.NotApplicable => receipt.Segments is [var segment] && segment.Status is SegmentEffect.Deleted,
            DeletionAssociation.Committed(var removed) => removed,
            _ => false,
        };
        if (receipt.Association is DeletionAssociation.Pending(var associationFailure))
            issues.Add(L10n.Text("保存会话关联") + " · " + Describe(associationFailure));
        issues.AddRange(receipt.CleanupFailures.Select(failure => L10n.Text("清理已删除会话") + " · " + Describe(failure)));
        return FromListing(receipt.Listing, complete, issues);
    }

    static ConversationManagementFeedback FromListing(ConversationListing listing, bool complete, List<string> issues)
    {
        if (listing is ConversationListing.Failed(var failure)) issues.Add(L10n.Text("刷新会话列表") + " · " + Describe(failure));
        return new(listing is ConversationListing.Refreshed(var snapshot) ? snapshot : null, complete, [.. issues]);
    }
}
