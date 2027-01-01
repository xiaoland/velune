/// The picker follows the choice that the composer actually applied. A late
/// catalogue can resolve that choice only while it still belongs to the picker.
struct ExecutionModelWait<Target: Equatable, Selection: Equatable> {
    enum Result: Equatable { case waiting, keepOpen, close }

    let target: Target
    let selection: Selection
    let revision: UInt64

    func resolve(target: Target, selection: Selection, revision: UInt64, failed: Bool,
                 effortsKnown: Bool, hasEfforts: Bool) -> Result {
        guard target == self.target, selection == self.selection, revision == self.revision, !failed else { return .keepOpen }
        guard effortsKnown else { return .waiting }
        return hasEfforts ? .keepOpen : .close
    }
}
