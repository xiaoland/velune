package app.velune.android

import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInputContent
import org.junit.Assert.assertEquals
import org.junit.Test

class RetainedDraftTest {
    @Test
    fun failedDeliveryAppendsKnownUnsentContentAndKeepsUncertainSendsSeparate() {
        val sent = ComposerInputContent("first", emptyList())
        val empty = ConversationState()
        val restored = empty.recoverFailedDelivery(sent, DeliveryFailure.NOT_SENT)
        assertEquals(sent, restored.composer.content)
        val uncertain = empty.recoverFailedDelivery(sent, DeliveryFailure.UNKNOWN)
        assertEquals("", uncertain.composer.draft)
        assertEquals(sent, uncertain.composer.retainedInputs.single().content)
        assertEquals(true, uncertain.composer.retainedInputs.single().outcomeUnknown)

        val file = ComposerAttachment("new", "next.txt", 2uL)
        val edited = ConversationState(composer = ComposerState(attachments = listOf(file)))
        val retained = edited.recoverFailedDelivery(sent, DeliveryFailure.NOT_SENT)
        assertEquals(ComposerInputContent("first", listOf(file)), retained.composer.content)
        assertEquals(emptyList<RetainedComposerInput>(), retained.composer.retainedInputs)
    }

}
