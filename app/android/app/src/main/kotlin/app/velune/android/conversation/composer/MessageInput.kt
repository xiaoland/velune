package app.velune.android

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

private class MessageInputSync(initialText: String, initialCursorRequest: Long?) {
    var appliedText = initialText
    var publishedText = initialText
    var cursorRequest = initialCursorRequest
}

@Composable
internal fun rememberMessageInput(
    text: String,
    onText: (String) -> Unit,
    cursorRequest: Long? = null,
): TextFieldState {
    val field = remember { TextFieldState(text, TextRange(text.length)) }
    val sync = remember { MessageInputSync(text, cursorRequest) }
    val publish = rememberUpdatedState(onText)
    SideEffect {
        val moveCursor = cursorRequest != null && cursorRequest != sync.cursorRequest
        if (text != sync.appliedText || moveCursor) {
            sync.appliedText = text
            val current = field.text.toString()
            val selection = field.selection
            // Draft echoes must leave the native selection and IME composition alone.
            if (moveCursor || (text != current && text != sync.publishedText)) {
                val appended = !moveCursor && current.isNotEmpty() && text.startsWith(current + "\n\n")
                field.edit {
                    if (appended) append(text.substring(current.length))
                    else if (current != text) replace(0, length, text)
                    this.selection = if (appended) selection else TextRange(text.length)
                }
                sync.publishedText = text
            }
        }
        sync.cursorRequest = cursorRequest
    }
    LaunchedEffect(field) {
        snapshotFlow { field.text.toString() }.collect { current ->
            if (current != sync.publishedText) {
                sync.publishedText = current
                if (current != sync.appliedText) publish.value(current)
            }
        }
    }
    return field
}

@Composable
internal fun MessageInput(
    field: TextFieldState,
    placeholder: String,
    readOnly: Boolean,
    modifier: Modifier = Modifier,
    fieldPadding: PaddingValues = PaddingValues(vertical = 12.dp),
    minHeight: Dp = 80.dp,
    alignment: Alignment = Alignment.TopStart,
    maxLines: Int = Int.MAX_VALUE,
) {
    BasicTextField(
        state = field,
        readOnly = readOnly,
        textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = maxLines),
        modifier = modifier.fillMaxWidth().selectParagraphOnTripleTap(field),
        decorator = { inner ->
            Box(
                Modifier.fillMaxWidth().heightIn(min = minHeight).padding(fieldPadding),
                contentAlignment = alignment,
            ) {
                if (field.text.isEmpty()) Text(
                    placeholder, style = MaterialTheme.typography.bodyLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                inner()
            }
        },
    )
}
