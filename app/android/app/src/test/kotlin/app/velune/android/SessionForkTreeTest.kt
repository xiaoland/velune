package app.velune.android

import app.velune.bindings.application.ConversationActivityStatus
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionForkTreeTest {
    private fun row(id: String, parent: String? = null, unread: Boolean = false) = SessionRow(
        peer = "mac", device = "Mac", runtime = null, active = null, project = null,
        listed = ListedConversation(
            conversation = ConversationSummary(id = id, title = ConversationTitle.Native(id), updatedAtUnixMs = 10L,
                createdAtUnixMs = 1L, runtimeId = "codex", cwd = null, canRename = true, canDelete = false,
                parentConversationId = null, nativeReadState = null, forkParentId = parent),
            nativeId = id,
            agentsUri = null,
            pinned = false,
            unread = unread,
            archived = false,
            status = ConversationActivityStatus.READ,
            project = null,
            moved = false,
            failed = false,
            group = null,
        ),
    )

    @Test
    fun nestsForksUnderListedParentsInGroupOrder() {
        val rows = listOf(row("a"), row("b"), row("a1", "a"), row("a2", "a"), row("a1x", "a1"), row("deep", "a1x"), row("orphan", "gone"))
        val tree = forkTree(rows, folded = emptySet(), searchActive = false)
        assertEquals(listOf("a", "a1", "a1x", "deep", "a2", "b", "orphan"), tree.map { it.row.listed.conversation.id })
        assertEquals(listOf(0, 1, 2, 2, 1, 0, 0), tree.map { it.depth })
        val byId = tree.associateBy { it.row.listed.conversation.id }
        assertTrue(byId.getValue("a1").continuesBelow)
        assertEquals(listOf(true), byId.getValue("a1x").continuations)
        assertFalse(byId.getValue("a2").continuesBelow)
        assertEquals(2, byId.getValue("deep").depth)
    }

    @Test
    fun foldingHidesDescendantsUnlessOneNeedsTheUser() {
        val rows = listOf(row("a"), row("a1", "a"), row("a1x", "a1"))
        val folded = forkTree(rows, folded = setOf(rows[0].key), searchActive = false)
        assertEquals(listOf("a"), folded.map { it.row.listed.conversation.id })
        assertEquals(2, folded.single().hiddenDescendants)
        assertTrue(folded.single().canFold)
        val unread = listOf(row("a"), row("a1", "a", unread = true))
        val open = forkTree(unread, folded = setOf(unread[0].key), searchActive = false)
        assertEquals(2, open.size)
        assertTrue(open.first().autoExpanded)
        assertFalse(open.first().canFold)
        assertEquals(2, forkTree(rows, setOf(rows[0].key), searchActive = true).size - 1)
    }

    @Test
    fun foldingAnotherDevicesParentDoesNotHideALocalFork() {
        val first = row("parent")
        val second = first.copy(peer = "pc")
        val child = row("child", "parent").copy(peer = "pc")
        val tree = forkTree(listOf(first, child, second), setOf(first.key), searchActive = false)
        assertEquals(listOf(first, second, child), tree.map { it.row })
        assertFalse(tree.first().hasChildren)
        assertEquals(1, tree.last().depth)
        assertEquals(0, forkTree(listOf(first, child), emptySet(), false).last().depth)
    }

    @Test
    fun cyclesAndSelfParentsBecomeRoots() {
        val rows = listOf(row("a", "b"), row("b", "a"), row("self", "self"))
        val tree = forkTree(rows, folded = emptySet(), searchActive = false)
        assertEquals(3, tree.size)
        assertEquals(setOf("a", "b", "self"), tree.map { it.row.listed.conversation.id }.toSet())
        assertEquals(2, tree.count { it.depth == 0 })
    }
}
