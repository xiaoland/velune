@main
struct CheckMobileComposerTurn {
    static func main() {
        let runtimeDefault = TurnChoice(effort: "high", permissionMode: "full_access")
        let next = resolveNextTurn(input: NextTurnInput(
            runtimeId: "pi", runtimeType: nil, providers: [],
            knownEfforts: ModelEfforts(model: nil, levels: ["medium", "high"]),
            newConversation: .chosen(choice: runtimeDefault)))
        precondition(next.effectiveEffort == "high")
        let inherited = makeMobileComposerTurn(text: "draft", attachments: ["composer:1"], choice: nil)
        precondition(inherited.effort == nil && inherited.permissionMode == nil)
        precondition(inherited.attachments == ["composer:1"])
        let chosen = makeMobileComposerTurn(text: "draft", attachments: [],
                                            choice: TurnChoice(effort: "medium", permissionMode: "read_only"))
        precondition(chosen.effort == "medium" && chosen.permissionMode == "read_only")
    }
}
