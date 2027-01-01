import Foundation

enum TranscriptTextUpdatePlan: Equatable {
    case append(location: Int, length: Int)
    case replace
}

/// Streaming normally appends to the exact attributed prefix. Detect that in
/// one pass so a text view can append only the suffix instead of resetting its
/// storage and losing the system selection.
func transcriptTextUpdatePlan(old: NSAttributedString, new: NSAttributedString) -> TranscriptTextUpdatePlan {
    guard new.length >= old.length, old.length > 0 else { return .replace }
    let prefix = new.attributedSubstring(from: NSRange(location: 0, length: old.length))
    guard prefix.isEqual(to: old) else { return .replace }
    return .append(location: old.length, length: new.length - old.length)
}

/// A selection over unchanged text remains valid after an append. Replacement
/// drops it because the old character range may no longer denote the same text.
func transcriptSelectionAfterUpdate(_ selection: NSRange, plan: TranscriptTextUpdatePlan) -> NSRange? {
    switch plan {
    case .append: return selection
    case .replace: return nil
    }
}
