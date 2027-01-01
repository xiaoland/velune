import Foundation

/// Compile with app/ios/Sources/Library/LibraryModel.swift, LibraryDraft.swift and LibraryTextDiff.swift.
@main struct CheckMobileLibrary {
    static var failures = 0
    static func expect(_ condition: Bool, _ behavior: String) {
        print("\(condition ? "PASS" : "FAIL") \(behavior)")
        if !condition { failures += 1 }
    }

    static func main() {
        let a = LibraryItem(id: "a", name: "alpha", kind: .skills)
        let b = LibraryItem(id: "b", name: "beta", kind: .skills)
        let c = LibraryItem(id: "c", name: "gamma", kind: .skills)
        let d = LibraryItem(id: "d", name: "delta", kind: .mcp)
        let catalog = LibraryCatalog(
            items: [d, c, b, a],
            runtimes: [LibraryRuntime(id: "r1", name: "Claude", kind: "claude"), LibraryRuntime(id: "r2", name: "Codex", kind: "codex")],
            unmanaged: [LibraryUnmanaged(runtimeID: "r1", kind: .skills, path: "x"), LibraryUnmanaged(runtimeID: "r2", kind: .mcp, path: "y")],
            states: [("a", "r1", .synced), ("a", "r2", .drifted(["SKILL.md"])),
                     ("b", "r1", .synced), ("b", "r2", .notEnabled),
                     ("c", "r1", .pending), ("c", "r2", .synced),
                     ("d", "r1", .missing(["m.json"]))])
        expect(catalog.summary("a") == .attention, "Drifted on any agent makes the resource need attention even when another agent is synced")
        expect(catalog.summary("d") == .attention, "Missing native content needs attention")
        expect(catalog.summary("b") == .synced, "Synced everywhere that is enabled does not need attention")
        expect(catalog.summary("c") == .pending, "Pending shows as to-sync, not synced")
        expect(catalog.summary("zzz") == .notEnabled, "Unknown resource is not enabled")
        expect(catalog.attentionCount(.skills) == 1 && catalog.attentionCount(.mcp) == 1, "Attention counts resources per kind, not agent states")
        expect(catalog.items(of: .skills).map(\.id) == ["a", "b", "c"], "Lists keep one kind, sorted by name")
        expect(catalog.unmanaged(of: .skills).count == 1 && catalog.unmanaged(of: .skills, runtime: "r2").isEmpty, "Unmanaged files filter by kind and agent")
        expect(catalog.state("a", "r2").needsAttention && !catalog.state("a", "r1").needsAttention && !catalog.state("a", "r3").isEnabled,
               "State lookup is per agent; unknown is not enabled")

        let reports = [LibraryReport(runtimeID: "r1", outcome: .done),
                       LibraryReport(runtimeID: "r2", outcome: .incomplete)]
        expect(reports.issues == [LibraryIssue(runtimeID: "r2", outcome: .incomplete, detail: nil)], "A save with a failed agent report produces exactly that issue")
        expect([LibraryReport(runtimeID: "r1", outcome: .done)].issues.isEmpty, "A fully applied save produces no issue")
        let partial = LibraryReport(runtimeID: "r1", outcome: .incomplete)
        let skipped = LibraryReport(runtimeID: "r1", outcome: .incomplete)
        let held = LibraryReport(runtimeID: "r1", outcome: .conflict(paths: ["SKILL.md"]))
        expect([partial, skipped, held, LibraryReport(runtimeID: "r1", outcome: .incomplete)].issues.count == 4, "Incomplete and conflicting reports are never silent")
        expect([held, LibraryReport(runtimeID: "r2", outcome: .done)].conflicts.map(\.runtimeID) == ["r1"], "Only conflicts are retried with overwrite after confirmation")

        var devices = LibraryDevices()
        let ga = devices.beginRefresh("mac")
        let gb = devices.beginRefresh("studio")
        devices.finish("mac", generation: ga, result: .success(catalog))
        expect(devices.catalog("studio") == nil && devices.state("studio").refreshing, "One device's catalog never appears under another")
        devices.finish("studio", generation: gb, result: .failure(LibraryReadFailure(message: "离线")))
        expect(devices.state("studio").failure == "离线" && devices.catalog("mac") == catalog && devices.state("mac").failure == nil, "A failure belongs to its own device")
        let g2 = devices.beginRefresh("mac")
        devices.finish("mac", generation: g2, result: .failure(LibraryReadFailure(message: "超时")))
        expect(devices.catalog("mac") == catalog && devices.state("mac").failure == "超时" && !devices.state("mac").refreshing,
               "A failed refresh keeps the previous catalog and records why")
        let old = devices.beginRefresh("mac")
        let new = devices.beginRefresh("mac")
        expect(!devices.finish("mac", generation: old, result: .success(LibraryCatalog())) && devices.catalog("mac") == catalog,
               "A superseded read cannot overwrite a newer one")
        devices.finish("mac", generation: new, result: .success(LibraryCatalog()))
        expect(devices.catalog("mac")?.items.isEmpty == true && devices.state("mac").failure == nil, "The newest read replaces the catalog and clears the failure")

        var edits = LibraryEdits()
        let key = LibraryEditKey.template("mac", "a")
        var draft = LibraryDraft(kind: .instructions)
        draft.id = "a"; draft.name = "alpha"
        edits[key] = LibrarySession(draft: draft)
        expect(!edits.hasUnsaved, "A freshly opened editor is not unsaved")
        edits[key]?.draft.body = "changed"
        expect(edits.isDirty(key) && edits.hasUnsaved && !edits.isDirty(.template("studio", "a")), "An edit marks only its own device's session unsaved")
        edits[key]?.draft.body = ""
        expect(!edits.isDirty(key), "Reverting the text clears the unsaved state")
        edits[key]?.invalidJSON = "bad"
        expect(edits.isDirty(key) && edits[key]?.canSave == false, "Unparsable MCP JSON is unsaved and blocks saving")
        edits[key]?.invalidJSON = nil
        let provisional = LibraryEditKey.new("mac", .skills)
        var fresh = LibraryDraft(kind: .skills)
        fresh.name = "n"
        edits[provisional] = LibrarySession(draft: LibraryDraft(kind: .skills))
        edits[provisional]?.draft = fresh
        edits.saved(provisional, id: "n1", sent: fresh)
        expect(edits[provisional] == nil && edits[.template("mac", "n1")]?.draft.id == "n1" && !edits.isDirty(.template("mac", "n1")),
               "Saving a new resource moves its editor to the host's id and clears unsaved")
        var typed = fresh
        typed.body = "more"
        edits[.template("mac", "n1")]?.draft = typed
        edits.saved(.template("mac", "n1"), id: "n1", sent: fresh)
        expect(edits.isDirty(.template("mac", "n1")), "Text typed while the save was in flight stays unsaved")
        expect(LibrarySession(draft: LibraryDraft(kind: .commands)).canSave == false, "A nameless resource cannot be saved")

        let binary = LibrarySkillFile(path: "icon.png", bytes: Data([0xff, 0xfe, 0x00]), executable: false)
        let text = LibrarySkillFile(path: "SKILL.md", bytes: Data("hi".utf8), executable: true)
        expect(binary.isBinary && binary.encoded == Data([0xff, 0xfe, 0x00]) && !text.isBinary && text.text == "hi", "Non-UTF-8 skill files stay binary and keep their bytes")
        var fileEdit = text
        fileEdit.text = "bye"
        expect(fileEdit.encoded == Data("bye".utf8) && fileEdit != text, "Editing a text file changes what is saved")

        let diff = LibraryTextDiff.lines(native: "a\nb", library: "a\nc")
        expect(diff == [LibraryDiffLine(change: .same, text: "a"), LibraryDiffLine(change: .removed, text: "b"), LibraryDiffLine(change: .added, text: "c")],
               "Drift view marks the agent's line as removed and the library's as added")
        expect(LibraryTextDiff.lines(native: "x\ny", library: "x\ny").allSatisfy { $0.change == .same }, "Identical copies show no change")
        expect(LibraryTextDiff.lines(native: nil, library: "x").map { $0.change } == [LibraryDiffLine.Change.added], "A file missing natively shows as entirely added")

        if failures > 0 { print("\(failures) failed"); exit(1) }
    }
}
