package app.velune.android

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

internal data class ComposerSlashAction(
    val name: String,
    val title: String,
    val perform: () -> Unit,
)

@Composable
internal fun ComposerSlashChoices(
    token: ComposerSlashToken,
    commands: List<ComposerSlashAction>,
    select: (ComposerSlashAction) -> Unit,
) {
    val rows = commands.filter { it.name.contains(token.query, ignoreCase = true) || it.title.contains(token.query, ignoreCase = true) }
    if (rows.isEmpty()) return
    Surface(color = MaterialTheme.colorScheme.surface) {
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 184.dp)) {
            items(rows, key = { it.name }) { action ->
                DropdownMenuItem(
                    text = {
                        Column {
                            Text("/${action.name}")
                            Text(action.title, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    },
                    onClick = { select(action) },
                )
            }
        }
    }
}
