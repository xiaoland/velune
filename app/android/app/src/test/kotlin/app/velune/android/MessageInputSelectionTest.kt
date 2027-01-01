package app.velune.android

import androidx.compose.ui.text.TextRange
import org.junit.Assert.assertEquals
import org.junit.Test

class MessageInputSelectionTest {
    @Test
    fun tripleTapExpandsTheWordWithoutSelectingAdjacentParagraphs() {
        val text = "first\n中文选词 and English\nlast"
        assertEquals(TextRange(6, 22), messageParagraphSelection(text, TextRange(6, 8)))
        assertEquals(TextRange(6, 22), messageParagraphSelection(text, TextRange(22, 15)))
        assertEquals(TextRange(23, 27), messageParagraphSelection(text, TextRange(23, 27)))
    }
}
