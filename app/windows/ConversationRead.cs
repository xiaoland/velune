namespace Velune;

static class ConversationRead
{
    internal static ConversationReference Reference(ConversationSummary summary, bool markingRead) =>
        new(summary.RuntimeId, summary.Id, summary.NativeReadState,
            markingRead && summary.NativeReadState == null ? summary.UpdatedAtUnixMs : null);

    internal static bool IsDisplayedActivityConflict(Exception failure) => failure is
        BindingException.Diagnostic { code: "displayed_activity_conflict" };

#if DEBUG
    internal static void Check()
    {
        var shown = new ConversationSummary("synthetic:read", new ConversationTitle.Untitled(), 10, null,
            "synthetic", null, false, false, null, null);
        var indexed = shown with { UpdatedAtUnixMs = 20 };
        var displayed = Reference(shown, markingRead: true);
        var manual = Reference(indexed, markingRead: true);
        var receipt = new NativeReadState("synthetic:read", "revision", true);
        var native = Reference(indexed with { NativeReadState = receipt }, markingRead: true);
        if (displayed.DisplayedActivityUnixMs != 10 || manual.DisplayedActivityUnixMs != 20
            || native.DisplayedActivityUnixMs != null || native.NativeReadState != receipt
            || Reference(indexed, markingRead: false).DisplayedActivityUnixMs != null)
            throw new InvalidOperationException("Conversation read evidence was lost or used for the wrong operation");
    }
#endif
}
