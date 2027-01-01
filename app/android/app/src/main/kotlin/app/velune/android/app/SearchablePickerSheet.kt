package app.velune.android

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SearchablePickerSheet(
    title: String,
    placeholder: String,
    clear: String,
    dismiss: () -> Unit,
    searchable: Boolean = true,
    choices: LazyListScope.(String) -> Unit,
) {
    var text by rememberSaveable { mutableStateOf("") }
    val results = rememberLazyListState()
    fun search(value: String) {
        text = value
        results.requestScrollToItem(0)
    }
    ModalBottomSheet(onDismissRequest = dismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        val focus = LocalFocusManager.current
        Column(Modifier.fillMaxWidth().padding(bottom = 16.dp)) {
            Text(title, style = MaterialTheme.typography.titleLarge, modifier = Modifier.padding(horizontal = 24.dp))
            if (searchable) OutlinedTextField(
                value = text, onValueChange = ::search,
                singleLine = true, label = { Text(placeholder) },
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { focus.clearFocus() }),
                trailingIcon = if (text.isEmpty()) null else ({
                    IconButton(onClick = { search("") }) { Icon(Icons.Filled.Close, clear) }
                }),
                modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp),
            )
            // Keep the search field anchored when a query reduces the list to one or zero rows.
            // IME insets can still constrain the sheet. Status-only lists wrap their content.
            val viewport = 420.dp
            LazyColumn(
                modifier = Modifier.heightIn(min = if (searchable) viewport else 0.dp, max = viewport).selectableGroup(),
                state = results,
            ) { choices(if (searchable) text.trim() else "") }
        }
    }
}

@Composable
internal fun PickerRow(title: String, selected: Boolean, detail: String? = null, choose: () -> Unit) {
    ListItem(
        headlineContent = { Text(title, maxLines = 2, overflow = TextOverflow.Ellipsis) },
        supportingContent = detail?.let { { Text(it, maxLines = 4, overflow = TextOverflow.Ellipsis) } },
        trailingContent = if (selected) ({ Icon(Icons.Filled.Check, null) }) else null,
        modifier = Modifier.selectable(selected, role = Role.RadioButton, onClick = choose),
    )
}
