package app.velune.android

internal data class ComposerSlashToken(val start: Int, val end: Int, val query: String)

internal fun composerSlashToken(text: String, caret: Int): ComposerSlashToken? {
    if (caret !in 1..text.length) return null
    var start = caret
    while (start > 0 && !text[start - 1].isComposerSpace()) start--
    if (start == caret || text[start] != '/') return null
    var end = caret
    while (end < text.length && !text[end].isComposerSpace()) end++
    var index = start + 1
    while (index < end) {
        val codePoint = text.codePointAt(index)
        if (!isNameCharacter(codePoint)) return null
        index += Character.charCount(codePoint)
    }
    return ComposerSlashToken(start, end, text.substring(start + 1, caret))
}

private fun Char.isComposerSpace(): Boolean = this in '\t'..'\r' || this == '\u0085' || Character.isSpaceChar(this)

private fun isNameCharacter(codePoint: Int): Boolean =
    Character.isLetterOrDigit(codePoint) || when (Character.getType(codePoint).toByte()) {
        Character.NON_SPACING_MARK, Character.COMBINING_SPACING_MARK, Character.ENCLOSING_MARK -> true
        else -> codePoint == '-'.code || codePoint == '_'.code
    }
