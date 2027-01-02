package app.velune.android

import app.velune.bindings.application.ComposerInputContent
import org.junit.Assert.assertEquals
import org.junit.Test

class RetainedDraftTest {
    @Test
    fun withdrawingQueuedMessageDisplaysCoreInputWithoutMergingPreviousText() {
        val current = ConversationState(composer = ComposerState(draft = "new text"))
        val withdrawn = ComposerInputContent("text from queue", emptyList())
        val visible = current.installWithdrawnDraft(withdrawn, emptyList())
        assertEquals(withdrawn, visible.composer.content)
    }
}
