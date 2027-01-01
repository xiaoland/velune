package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

/** A child replaces the content, never its parent dialog or its back dispatcher. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ActionSheet(
    dismiss: () -> Unit,
    navigateUp: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = dismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        SheetBackHandler(enabled = navigateUp != null) { navigateUp?.invoke() }
        content()
    }
}

@Composable
internal fun SheetPageTitle(title: String, back: (() -> Unit)? = null, action: @Composable (() -> Unit)? = null) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = if (back == null) 24.dp else 8.dp, end = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (back != null) IconButton(onClick = back) {
            Icon(Icons.AutoMirrored.Filled.ArrowBack, L10n.text("返回"))
        }
        Text(title, Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleMedium)
        action?.invoke()
    }
}

@Composable
internal fun SheetActionRow(
    title: String,
    icon: ImageVector,
    enabled: Boolean = true,
    reason: String? = null,
    opensPage: Boolean = false,
    trailing: @Composable (() -> Unit)? = null,
    choose: () -> Unit,
) {
    ListItem(
        headlineContent = { Text(title) },
        supportingContent = reason?.let { { Text(it) } },
        leadingContent = { Icon(icon, null) },
        trailingContent = if (opensPage) {
            { Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null) }
        } else trailing,
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = Modifier.alpha(if (enabled || reason != null) 1f else 0.38f)
            .clickable(enabled = enabled, role = Role.Button, onClick = choose),
    )
}
