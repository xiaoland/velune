package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ComposerDraftAction
import app.velune.bindings.application.ComposerDraftEntry
import app.velune.bindings.application.ComposerDraftSource
import java.text.DateFormat
import java.util.Date

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RetainedDraftSheet(
    state: ConversationState,
    useDraft: (ComposerDraftEntry) -> Boolean,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.navigationBarsPadding()) {
            Text(L10n.text("草稿"), style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
            LazyColumn(Modifier.weight(1f, fill = false).padding(bottom = 16.dp)) {
                items(state.composer.drafts, key = { it.inputId }) { draft ->
                    val detail = listOfNotNull(
                        when (draft.source) {
                            ComposerDraftSource.CODEX -> L10n.text("来自 Codex 的草稿")
                            ComposerDraftSource.RETAINED -> L10n.text("搁置草稿")
                            ComposerDraftSource.SUBMISSION_UNKNOWN -> L10n.text("发送结果未知")
                        },
                        L10n.text("上次发送结果待确认。再次发送前，请先查看会话记录。").takeIf { draft.source == ComposerDraftSource.SUBMISSION_UNKNOWN },
                        draft.updatedAtUnixMs.takeIf { it > 0 }?.let { DateFormat.getDateTimeInstance().format(Date(it)) },
                    ).joinToString(L10n.text("，"))
                    ListItem(
                        headlineContent = { Text(draft.summary, maxLines = 2, overflow = TextOverflow.Ellipsis) },
                        supportingContent = { Text(detail) },
                        modifier = Modifier.clickable(enabled = draft.action is ComposerDraftAction.OpenConversation || state.canUseRetainedDraft) {
                            if (useDraft(draft)) onDismiss()
                        },
                    )
                }
            }
        }
    }
}
