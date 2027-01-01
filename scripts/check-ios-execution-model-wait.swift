@main
struct CheckExecutionModelWait {
    static func main() {
        typealias Wait = ExecutionModelWait<String, String?>
        let selection = Wait(target: "agent/project", selection: "A", revision: 1)
        func resolution(_ applied: String? = "A", revision: UInt64 = 1, failed: Bool = false,
                        ready: Bool = false, withEfforts: Bool = false) -> Wait.Result {
            selection.resolve(target: "agent/project", selection: applied, revision: revision, failed: failed,
                              effortsKnown: ready, hasEfforts: withEfforts)
        }
        precondition(resolution() == .waiting)
        precondition(resolution(nil, revision: 2) == .keepOpen, "reset before the catalogue answers")
        precondition(resolution("B", ready: true) == .keepOpen, "replacement before the original catalogue answers")
        precondition(resolution("A", revision: 2, ready: true) == .keepOpen, "late answer after reset to the same effective model")
        precondition(resolution(failed: true) == .keepOpen, "catalogue failure cannot leave the spinner running")
        precondition(resolution(ready: true, withEfforts: true) == .keepOpen)
        precondition(resolution(ready: true) == .close)
        precondition(selection.resolve(target: "other", selection: "A", revision: 1, failed: false,
                                       effortsKnown: true, hasEfforts: false) == .keepOpen)
        print("PASS iPad model wait follows applied selection, target, reset and catalogue result")
    }
}
