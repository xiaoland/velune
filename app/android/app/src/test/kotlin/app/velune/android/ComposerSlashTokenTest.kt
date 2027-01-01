package app.velune.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ComposerSlashTokenTest {
    @Test
    fun usesTheWholeTokenAndOnlyTheQueryBeforeTheCaret() {
        val text = "🌙 /model keep"
        assertEquals(ComposerSlashToken(3, 9, "mo"), composerSlashToken(text, 6))
        assertEquals(ComposerSlashToken(0, 4, ""), composerSlashToken("/new", 1))
        assertEquals(ComposerSlashToken(7, 9, "试"), composerSlashToken("line 1\n/试", 9))
        assertEquals(ComposerSlashToken(2, 5, "e\u0301"), composerSlashToken("a\u0085/e\u0301", 5))
    }

    @Test
    fun pathAndUrlSegmentsDoNotTriggerApplicationCommands() {
        listOf("a/b", "https://host/model", "draft /model/path", "draft /model.txt", "word,/model")
            .forEach { assertNull(it, composerSlashToken(it, it.length)) }
        assertNull(composerSlashToken("draft /model/path", 10))
    }
}
