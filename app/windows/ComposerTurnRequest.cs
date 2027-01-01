using VeluneFfi.ApplicationApi;

namespace Velune;

static class ComposerTurnRequest
{
    internal static ComposedTurn Create(string text, string[] attachments, TurnChoice? choice) =>
        new(Text: text, Effort: choice?.Effort, Attachments: attachments, PermissionMode: choice?.PermissionMode);
}
