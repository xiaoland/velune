import Foundation

struct ComposerSlashToken: Equatable {
    let range: NSRange
    let query: String

    static func atCaret(in text: NSString, selection: NSRange) -> Self? {
        let caret = selection.location
        guard selection.length == 0, caret > 0, caret <= text.length else { return nil }
        func isSpace(_ index: Int) -> Bool {
            guard let scalar = UnicodeScalar(text.character(at: index)) else { return false }
            return scalar.properties.isWhitespace
        }
        var start = caret
        while start > 0 && !isSpace(start - 1) { start -= 1 }
        guard start < caret, text.character(at: start) == 47 else { return nil }
        var end = caret
        while end < text.length && !isSpace(end) { end += 1 }
        let word = text.substring(with: NSRange(location: start + 1, length: end - start - 1))
        guard word.unicodeScalars.allSatisfy(isNameCharacter) else { return nil }
        return Self(range: NSRange(location: start, length: end - start),
                    query: text.substring(with: NSRange(location: start + 1, length: caret - start - 1)))
    }

    private static func isNameCharacter(_ scalar: UnicodeScalar) -> Bool {
        switch scalar.properties.generalCategory {
        case .uppercaseLetter, .lowercaseLetter, .titlecaseLetter, .modifierLetter, .otherLetter,
             .nonspacingMark, .spacingMark, .enclosingMark, .decimalNumber:
            return true
        default:
            return scalar == "-" || scalar == "_"
        }
    }
}
