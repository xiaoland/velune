package app.velune.android

import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputContent
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DraftWriteTest {
    private val sent = ComposerInputContent("手机已发出的这一版", listOf(ComposerAttachment("first-file", "note.txt", 10uL)))

    @Test
    fun recognizesOnlyTheExactCommittedSuccessorAfterLosingTheReceipt() {
        val write = DraftWrite("input", 4uL, sent)
        val committed = ComposerInput("input", 5uL, sent)
        assertTrue(write.matches(committed))
        assertFalse(write.matches(committed.copy(revision = 4uL)))
        assertFalse(write.matches(committed.copy(revision = 6uL)))
        assertFalse(write.matches(committed.copy(id = "replacement")))
        assertFalse(write.matches(committed.copy(content = sent.copy(attachments = emptyList()))))
        assertFalse(write.matches(committed.copy(content = sent.copy(text = "另一份内容"))))
    }

    @Test
    fun recognizesTheCreationOfTheSameUnboundInput() {
        val write = DraftWrite("new-input", null, sent)
        assertTrue(write.matches(ComposerInput("new-input", 1uL, sent)))
        assertFalse(write.matches(ComposerInput("new-input", 2uL, sent)))
    }
}
