package app.velune.android.preview

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import app.velune.android.ConversationState
import app.velune.bindings.conversation.InteractionReplyAccess

@Composable
internal fun QuestionAccessPreview(
    enabled: Boolean,
    onAccessChange: (Boolean, String?) -> Unit,
    content: @Composable () -> Unit,
) {
    Column {
        if (enabled) {
            Row {
                TextButton(onClick = { onAccessChange(true, "提交后由 Codex 执行") }) { Text("外部可排队") }
                TextButton(onClick = { onAccessChange(false, "Codex 正在控制此会话；草稿已保留，释放后可继续") }) { Text("不可回答") }
                TextButton(onClick = { onAccessChange(true, null) }) { Text("恢复 Velune") }
            }
        }
        content()
    }
}

internal fun ConversationState.withQuestionAccess(allowed: Boolean, reason: String?): ConversationState {
    val interactionId = interactions.firstOrNull()?.id ?: return this
    return copy(
        controls = controls.copy(
            interactionReplies = listOf(
                InteractionReplyAccess(
                    interactionId = interactionId,
                    allowed = allowed,
                    answerInParent = false,
                    reason = reason,
                ),
            ),
        ),
    )
}
