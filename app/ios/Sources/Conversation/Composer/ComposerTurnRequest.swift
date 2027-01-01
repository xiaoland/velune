#if canImport(VeluneBindings)
import VeluneBindings
#endif

func makeMobileComposerTurn(text: String, attachments: [String], choice: TurnChoice?) -> ComposedTurn {
    ComposedTurn(text: text, effort: choice?.effort, permissionMode: choice?.permissionMode, attachments: attachments)
}
