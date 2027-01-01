using Velune;
using VeluneFfi.ApplicationApi;

var displayed = VeluneApplicationApiMethods.ResolveNextTurn(new NextTurnInput(
    "pi", null, [], new NewConversationChoice.Chosen(new TurnChoice(null, "high", "full_access")),
    KnownEfforts: new ModelEfforts(null, ["medium", "high"])));
if (displayed.EffectiveEffort != "high")
    throw new InvalidOperationException("The fixture must display the configured effort.");
var inherited = ComposerTurnRequest.Create("draft", ["composer:1"], null);
if (inherited.Effort != null || inherited.PermissionMode != null || inherited.Attachments.Length != 1)
    throw new InvalidOperationException("Inherited settings belong to the host.");
var chosen = ComposerTurnRequest.Create("draft", [], new TurnChoice(null, "medium", "read_only"));
if (chosen.Effort != "medium" || chosen.PermissionMode != "read_only")
    throw new InvalidOperationException("The request must preserve the explicit settings.");
