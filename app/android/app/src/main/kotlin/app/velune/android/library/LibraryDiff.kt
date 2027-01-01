package app.velune.android

internal enum class DiffMark { SAME, REMOVED, ADDED }
internal data class DiffLine(val mark: DiffMark, val text: String)

// A drift file is small, but the table is quadratic; past this size show a plain replacement.
private const val DIFF_CELL_LIMIT = 4_000_000L

/** Line diff between the native text and what the library would write. A missing side counts as empty. */
internal fun lineDiff(native: String?, library: String?): List<DiffLine> {
    val old = native?.split('\n').orEmpty()
    val new = library?.split('\n').orEmpty()
    if (old.size.toLong() * new.size > DIFF_CELL_LIMIT) {
        return old.map { DiffLine(DiffMark.REMOVED, it) } + new.map { DiffLine(DiffMark.ADDED, it) }
    }
    val common = Array(old.size + 1) { IntArray(new.size + 1) }
    for (i in old.indices.reversed()) for (j in new.indices.reversed()) {
        common[i][j] = if (old[i] == new[j]) common[i + 1][j + 1] + 1 else maxOf(common[i + 1][j], common[i][j + 1])
    }
    val result = mutableListOf<DiffLine>()
    var i = 0
    var j = 0
    while (i < old.size || j < new.size) {
        when {
            i < old.size && j < new.size && old[i] == new[j] -> { result += DiffLine(DiffMark.SAME, old[i]); i++; j++ }
            i < old.size && (j == new.size || common[i + 1][j] >= common[i][j + 1]) -> result += DiffLine(DiffMark.REMOVED, old[i++])
            else -> result += DiffLine(DiffMark.ADDED, new[j++])
        }
    }
    return result
}
