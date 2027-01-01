package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.EditPlacement

@Composable
internal fun MessageEditHeader(
    title: String,
    enabled: Boolean,
    onDismiss: () -> Unit,
    actions: @Composable RowScope.() -> Unit = {},
) {
    Row(
        Modifier.fillMaxWidth().padding(bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f).semantics { heading() })
        actions()
        IconButton(enabled = enabled, onClick = onDismiss) {
            Icon(Icons.Filled.Close, L10n.text("取消"), Modifier.size(textActionIconSize(MaterialTheme.typography.titleMedium)))
        }
    }
}

@Composable
internal fun MessageEditInput(field: TextFieldState, readOnly: Boolean) {
    Surface(shape = MaterialTheme.shapes.medium, color = MaterialTheme.colorScheme.surfaceContainerHighest) {
        MessageInput(field, L10n.text("修改消息内容"), readOnly = readOnly,
            fieldPadding = PaddingValues(12.dp), minHeight = 104.dp, maxLines = 6)
    }
}

@Composable
internal fun MessageEditExecution(summary: ExecutionSummary, agent: HarnessLabel?, enabled: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .heightIn(min = 56.dp).padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(L10n.text("执行配置"), style = MaterialTheme.typography.titleSmall)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (agent != null) HarnessBadge(agent, size = textActionIconSize(MaterialTheme.typography.bodyMedium))
                Text(summary.model, Modifier.weight(1f, fill = false), maxLines = 2, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                summary.effort?.let {
                    Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
        if (enabled) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null,
            Modifier.padding(horizontal = 12.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
internal fun MessageEditAttachments(
    files: List<ComposerFileChip>,
    enabled: Boolean,
    canAdd: Boolean = enabled,
    uploading: Boolean = false,
    remove: (String) -> Unit,
    add: (List<suspend () -> ComposerFileUpload>) -> Unit,
) {
    val choose = rememberComposerAttachmentPicker(add)
    Column(Modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().clickable(enabled = canAdd && !uploading, role = Role.Button,
                onClickLabel = L10n.text("添加附件"), onClick = choose).heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(if (uploading) L10n.text("正在添加附件") else L10n.text("附件"),
                Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
            Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
                val size = textActionIconSize(MaterialTheme.typography.titleSmall)
                if (uploading) CircularProgressIndicator(Modifier.size(size), strokeWidth = 2.dp)
                else Icon(Icons.Outlined.AttachFile, L10n.text("添加附件"), Modifier.size(size),
                    tint = if (canAdd) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (files.isNotEmpty()) ComposerAttachmentChips(files, enabled, remove, showFileRows = true)
    }
}

@Composable
internal fun MessageEditPlacement(
    placement: EditPlacement,
    canReplace: Boolean,
    enabled: Boolean,
    onSelect: (EditPlacement) -> Unit,
) {
    val openAfterKeyboard = rememberOpenAfterKeyboardDismissal()
    var expanded by remember(canReplace, enabled) { mutableStateOf(false) }
    val picker = if (canReplace) Modifier.clickable(enabled = enabled, role = Role.Button) {
        openAfterKeyboard { expanded = true }
    } else Modifier
    Row(
        Modifier.fillMaxWidth().then(picker).heightIn(min = 48.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(L10n.text("发送模式"), Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
        Box {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(placement.modeLabel(), style = MaterialTheme.typography.bodyMedium)
                if (canReplace) Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
                    Icon(Icons.Filled.ExpandMore, null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
            DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                for (option in EditPlacement.entries) {
                    DropdownMenuItem(
                        text = { Text(option.modeLabel()) },
                        modifier = Modifier.semantics { selected = placement == option },
                        trailingIcon = { if (placement == option) Icon(Icons.Filled.Check, null) },
                        onClick = {
                            expanded = false
                            onSelect(option)
                        },
                    )
                }
            }
        }
    }
}

private fun EditPlacement.modeLabel() = when (this) {
    EditPlacement.IN_PLACE -> L10n.text("原会话")
    EditPlacement.FORK -> L10n.text("新会话")
}
