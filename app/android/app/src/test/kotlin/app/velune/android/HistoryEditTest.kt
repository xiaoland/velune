package app.velune.android

import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.EditPlacement
import app.velune.bindings.conversation.EditableMessage
import app.velune.bindings.conversation.MessageRole
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HistoryEditTest {
    private val message = DeliveredMessage(1uL, true, "original", MessageRole.USER, null,
        listOf(DeliveredBlock.Text("原文")))
    private val editable = EditableMessage(message.id, inPlace = true, revision = "before", followingTurns = 2u)
    private val initial = HistoryEditReview(message, editable, null, null, "runtime", null)
    private val ready = HistoryAttachmentStatus.Ready(HistoryEditAttachmentContent("notes.txt", byteArrayOf(1)))

    @Test
    fun placementPairsTheConsequenceWithTheAction() {
        val original = historyEditConfirmation(initial, null, false, "修订", emptyList())
        assertEquals(EditPlacement.IN_PLACE, original.placement)
        assertEquals("替换并发送", original.button)
        assertEquals("替换这条消息及之后的 2 轮", original.consequence)
        assertTrue(original.canSend)

        val running = historyEditConfirmation(initial, null, true, "修订", emptyList())
        assertEquals("将先停止当前回复，再替换这条消息及之后的 2 轮", running.consequence)

        val fork = historyEditConfirmation(initial, EditPlacement.FORK, true, "修订", emptyList())
        assertEquals("新建并发送", fork.button)
        assertEquals("以这条消息之前的内容新建会话，原会话不变", fork.consequence)
        assertTrue(fork.canSend)
    }

    @Test
    fun usesCoreReasonAndDefaultsToNewConversationWhenInPlaceIsUnavailable() {
        val review = initial.copy(editable = editable.copy(inPlace = false), inPlaceReason = "会话由另一客户端控制")
        val confirmation = historyEditConfirmation(review, EditPlacement.IN_PLACE, false, "修订", emptyList())
        assertFalse(review.canReplace)
        assertEquals(EditPlacement.FORK, confirmation.placement)
        assertEquals("会话由另一客户端控制，将新建会话", confirmation.consequence)
        assertEquals("新建并发送", confirmation.button)
        assertTrue(confirmation.canSend)
    }

    @Test
    fun attachmentsBlockSendUntilEveryRemainingFileIsReady() {
        val loading = HistoryAttachmentStatus.Loading
        val unavailable = HistoryAttachmentStatus.Unavailable
        assertEquals("读取中", loading.label(original = true))
        assertNull(ready.label(original = true))
        assertEquals("原文件不可用", unavailable.label(original = true))

        val waiting = historyEditConfirmation(initial, null, false, "修订", listOf(ready, loading))
        assertFalse(waiting.canSend)
        assertEquals("附件读取完成后即可发送", waiting.attachmentIssue)

        val failed = historyEditConfirmation(initial, null, false, "修订", listOf(ready, unavailable))
        assertFalse(failed.canSend)
        assertEquals("请重新读取或移除不可用的附件", failed.attachmentIssue)

        assertTrue(historyEditConfirmation(initial, null, false, "", listOf(ready)).canSend)
        assertTrue(historyEditConfirmation(initial, null, false, "修订", emptyList()).canSend)
        assertFalse(historyEditConfirmation(initial, null, false, "", emptyList()).canSend)
    }

    @Test
    fun refreshedReviewUsesNewRevisionAndFollowingTurns() {
        val refreshed = initial.copy(editable = editable.copy(revision = "after", followingTurns = 3u))
        val confirmation = historyEditConfirmation(refreshed, EditPlacement.IN_PLACE, false, "修订", listOf(ready))
        assertEquals("after", confirmation.revision)
        assertEquals("替换这条消息及之后的 3 轮", confirmation.consequence)
        assertTrue(confirmation.canSend)

        val fork = historyEditConfirmation(refreshed, EditPlacement.FORK, true, "修订", listOf(ready))
        assertEquals("after", fork.revision)
        assertEquals(EditPlacement.FORK, fork.placement)
    }

    @Test
    fun absentTargetInvalidatesTheRevisionWithTheDraftStillPresent() {
        val removed = initial.copy(message = null)
        val confirmation = historyEditConfirmation(removed, EditPlacement.IN_PLACE, false, "修订", listOf(ready))
        assertNull(confirmation.revision)
        assertFalse(removed.canReplace)
        assertFalse(confirmation.canSend)
    }
}
