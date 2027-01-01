package app.velune.android

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationOrderPlan
import app.velune.bindings.application.ConversationOrderRow
import app.velune.bindings.application.ProjectLibraryOperation
import app.velune.bindings.application.ProjectSessionAddress
import app.velune.bindings.application.conversationGroupAllowsReorder
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal class SessionOrderGroup(val section: SessionSection, val nodes: List<ForkNode>, group: ConversationGroupKey) {
    val indices = nodes.mapIndexed { i, node -> node.row.key to i }.toMap()
    val plan by lazy {
        ConversationOrderPlan(group, nodes.map { node ->
            val listed = node.row.listed
            val summary = listed.conversation
            ConversationOrderRow(
                ProjectSessionAddress(node.row.peer, summary.runtimeId, summary.id),
                summary.forkParentId.takeIf { node.depth > 0 },
                listed.positions,
            )
        })
    }
}

internal class SessionMove(
    val group: SessionOrderGroup,
    val index: Int,
    private val save: (SessionRow, ProjectLibraryOperation) -> Unit,
) {
    val node get() = group.nodes[index]
    private val siblings by lazy { group.plan.siblings(index.toUInt()).map { it.toInt() } }
    private val place by lazy { siblings.indexOf(index) }
    val canDrag get() = siblings.size > 1
    val canMoveUp get() = place > 0
    val canMoveDown get() = place in 0 until siblings.lastIndex

    fun step(delta: Int) = moveTo(siblings.getOrNull(place + delta))

    fun moveTo(destination: Int?): Boolean {
        if (destination == null) return false
        val action = group.plan.moveTo(index.toUInt(), destination.toUInt()) ?: return false
        save(node.row, action)
        return true
    }

    fun restore(): (() -> Unit)? = group.plan.restore()?.let { { save(node.row, it) } }

    fun destination(key: Any?): Int? {
        val hovered = group.indices[key] ?: return null
        val sibling = siblings.lastOrNull { it <= hovered } ?: return null
        return sibling.takeIf { it != index && hovered < group.plan.endIndex(it.toUInt()).toInt() }
    }

    fun insertionKey(destination: Int): String {
        val line = if (destination < index) destination else group.plan.endIndex(destination.toUInt()).toInt() - 1
        return group.nodes[line].row.key
    }
}

internal fun Modifier.sessionOrderKeys(move: SessionMove?): Modifier =
    if (move == null) this else onPreviewKeyEvent {
        it.type == KeyEventType.KeyDown && it.isAltPressed && when (it.key) {
            Key.DirectionUp -> move.step(-1)
            Key.DirectionDown -> move.step(1)
            else -> false
        }
    }

internal data class SessionDrag(
    val source: SessionMove,
    val grabY: Float,
    val at: Offset,
    val destination: Int?,
)

internal class SessionOrder(
    val list: LazyListState,
    val moves: Map<String, SessionMove>,
    val menu: (SessionRow) -> Unit,
    val busy: (String) -> Boolean,
) {
    var drag by mutableStateOf<SessionDrag?>(null)
    fun rowAt(y: Float) = list.layoutInfo.visibleItemsInfo.firstOrNull { y >= it.offset && y < it.offset + it.size }
    fun update(value: SessionDrag) {
        drag = value.copy(destination = value.source.destination(rowAt(value.at.y)?.key))
    }
}

@Composable
internal fun rememberSessionOrder(
    list: LazyListState,
    rows: List<Pair<SessionSection, List<ForkNode>>>,
    enabled: Boolean,
    save: (suspend (SessionRow, ProjectLibraryOperation) -> Unit)?,
    snackbar: SnackbarHostState,
    busy: (String) -> Boolean,
    menu: (SessionRow) -> Unit,
): SessionOrder {
    val scope = rememberCoroutineScope()
    val onSave by rememberUpdatedState(save)
    val onMenu by rememberUpdatedState(menu)
    val isBusy by rememberUpdatedState(busy)
    var pending by remember { mutableStateOf(false) }
    return remember(list, rows, enabled, save != null) {
        val commit: (SessionRow, ProjectLibraryOperation) -> Unit = { row, action ->
            if (!pending && !isBusy(row.key)) {
                pending = true
                scope.launch {
                    try {
                        onSave?.invoke(row, action)
                    } catch (error: CancellationException) {
                        throw error
                    } catch (error: Exception) {
                        scope.launch { snackbar.showSnackbar(error.describe(), withDismissAction = true) }
                    } finally {
                        pending = false
                    }
                }
            }
        }
        val moves = buildMap {
            if (enabled && save != null) for ((section, nodes) in rows) {
                val key = section.pages.firstOrNull()?.id?.group ?: continue
                if (nodes.isEmpty() || !conversationGroupAllowsReorder(key)) continue
                val group = SessionOrderGroup(section, nodes, key)
                nodes.forEachIndexed { index, node ->
                    if (node.row.manageable) put(node.row.key, SessionMove(group, index, commit))
                }
            }
        }
        SessionOrder(list, moves, { onMenu(it) }, { isBusy(it) || pending })
    }
}
