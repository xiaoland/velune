package app.velune.android

internal data class ForkNode(
    val row: SessionRow,
    val depth: Int,
    val continuations: List<Boolean>,
    val continuesBelow: Boolean,
    val hasChildren: Boolean,
    val expanded: Boolean,
    val autoExpanded: Boolean,
    val hiddenDescendants: Int,
) {
    val canFold get() = hasChildren && !autoExpanded
}

internal const val MAX_FORK_DEPTH = 2

internal fun forkTree(rows: List<SessionRow>, folded: Set<String>, searchActive: Boolean): List<ForkNode> {
    val indices = HashMap<Pair<String, String>, Int>(rows.size)
    rows.forEachIndexed { index, row -> indices.putIfAbsent(row.peer to row.listed.conversation.id, index) }
    val parents = rows.mapIndexed { index, row ->
        row.listed.conversation.forkParentId?.let { indices[row.peer to it] }?.takeIf { it != index }
    }.toMutableList()
    breakCycles(parents)
    val children = List(rows.size) { mutableListOf<Int>() }
    val roots = mutableListOf<Int>()
    rows.indices.forEach { index -> parents[index]?.let { children[it] += index } ?: roots.add(index) }

    val order = mutableListOf<Int>()
    val stack = ArrayDeque(roots)
    while (stack.isNotEmpty()) {
        val index = stack.removeLast()
        order += index
        stack.addAll(children[index])
    }
    val counts = IntArray(rows.size)
    val urgent = BooleanArray(rows.size)
    order.asReversed().forEach { index ->
        val parent = parents[index] ?: return@forEach
        val row = rows[index]
        counts[parent] += 1 + counts[index]
        urgent[parent] = urgent[parent] || urgent[index] || row.waiting || row.running || row.listed.unread
    }

    data class Position(val index: Int, val depth: Int, val continuations: List<Boolean>, val last: Boolean, val carried: Boolean)
    val pending = ArrayDeque(roots.asReversed().map { Position(it, 0, emptyList(), it == roots.last(), false) })
    val nodes = mutableListOf<ForkNode>()
    while (pending.isNotEmpty()) {
        val (index, depth, continuations, last, carried) = pending.removeLast()
        val hasChildren = children[index].isNotEmpty()
        val auto = hasChildren && (searchActive || urgent[index])
        val expanded = hasChildren && (auto || rows[index].key !in folded)
        nodes += ForkNode(
            rows[index], depth, continuations, continuesBelow = !last || carried,
            hasChildren = hasChildren, expanded = expanded, autoExpanded = auto,
            hiddenDescendants = if (expanded) 0 else counts[index],
        )
        if (!expanded) continue
        val next = if (depth in 1 until MAX_FORK_DEPTH) continuations + !last else continuations
        val carry = depth == MAX_FORK_DEPTH && (!last || carried)
        val siblings = children[index]
        siblings.asReversed().forEach { child ->
            pending.addLast(Position(child, minOf(depth + 1, MAX_FORK_DEPTH), next, child == siblings.last(), carry))
        }
    }
    return nodes
}

private fun breakCycles(parents: MutableList<Int?>) {
    val state = IntArray(parents.size)
    for (start in parents.indices) {
        if (state[start] != 0) continue
        val path = mutableListOf<Int>()
        var current = start as Int?
        while (current != null && state[current] == 0) {
            state[current] = 1
            path += current
            current = parents[current]
        }
        if (current != null && state[current] == 1) parents[current] = null
        path.forEach { state[it] = 2 }
    }
}
