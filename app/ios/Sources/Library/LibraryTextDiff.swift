import Foundation

struct LibraryDiffLine: Equatable, Sendable {
    enum Change: Sendable { case removed, added, same }
    let change: Change
    let text: String
}

/// A line diff of the agent's copy (old) against the library's (new): what overwriting would change.
enum LibraryTextDiff {
    static func lines(native: String?, library: String?) -> [LibraryDiffLine] {
        let old = native?.components(separatedBy: "\n") ?? []
        let new = library?.components(separatedBy: "\n") ?? []
        var removed = Set<Int>(), inserted = Set<Int>()
        for change in new.difference(from: old) {
            switch change {
            case .remove(let offset, _, _): removed.insert(offset)
            case .insert(let offset, _, _): inserted.insert(offset)
            }
        }
        var result: [LibraryDiffLine] = []
        var i = 0, j = 0
        while i < old.count || j < new.count {
            if i < old.count, removed.contains(i) { result.append(LibraryDiffLine(change: .removed, text: old[i])); i += 1 }
            else if j < new.count, inserted.contains(j) { result.append(LibraryDiffLine(change: .added, text: new[j])); j += 1 }
            else if i < old.count { result.append(LibraryDiffLine(change: .same, text: old[i])); i += 1; j += 1 }
            else { break }
        }
        return result
    }
}
