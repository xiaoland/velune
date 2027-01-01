package app.velune.android

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.changedToUpIgnoreConsumed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.TextRange

// Compose handles touch double taps as word selection, including each subsequent quick tap.
// Extend the third tap's native selection after its up event; leave its gesture and toolbar intact.
internal fun Modifier.selectParagraphOnTripleTap(field: TextFieldState): Modifier = pointerInput(field) {
    var previous: PointerInputChange? = null
    var consecutiveTaps = 0
    awaitEachGesture {
        val pass = PointerEventPass.Final
        val down = awaitFirstDown(requireUnconsumed = false, pass = pass)
        val preceding = previous
        previous = null
        if (down.type != PointerType.Touch || currentEvent.changes.size != 1) {
            consecutiveTaps = 0
            return@awaitEachGesture
        }
        val slop = viewConfiguration.touchSlop
        val follows = preceding != null &&
            down.uptimeMillis - preceding.uptimeMillis < viewConfiguration.doubleTapTimeoutMillis &&
            (down.position - preceding.position).getDistance() < slop
        consecutiveTaps = if (follows) consecutiveTaps + 1 else 1
        while (true) {
            val change = awaitPointerEvent(pass).changes.singleOrNull()
            if (change == null || change.id != down.id ||
                change.uptimeMillis - down.uptimeMillis >= viewConfiguration.longPressTimeoutMillis ||
                (change.position - down.position).getDistance() >= slop
            ) {
                consecutiveTaps = 0
                return@awaitEachGesture
            }
            if (change.changedToUpIgnoreConsumed()) break
        }
        previous = down
        if (consecutiveTaps == 3 && !field.selection.collapsed) {
            val paragraph = messageParagraphSelection(field.text, field.selection)
            if (paragraph != field.selection) field.edit { selection = paragraph }
        }
    }
}

internal fun messageParagraphSelection(text: CharSequence, word: TextRange): TextRange {
    val start = text.lastIndexOf('\n', word.min - 1) + 1
    val end = text.indexOf('\n', word.max).takeIf { it >= 0 } ?: text.length
    return TextRange(start, end)
}
