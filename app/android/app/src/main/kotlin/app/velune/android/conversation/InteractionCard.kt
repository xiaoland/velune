package app.velune.android

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.outlined.Shield
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import app.velune.bindings.conversation.InteractionReplyAccess
import app.velune.bindings.conversation.InteractionAnswer
import app.velune.bindings.conversation.ApprovalOptionKind
import app.velune.bindings.conversation.InteractionKind
import app.velune.bindings.conversation.InteractionOption
import app.velune.bindings.conversation.InteractionQuestion
import app.velune.bindings.conversation.RuntimeInteraction
import app.velune.bindings.conversation.RuntimeInteractionReply

// Only localize options synthesized by the runtime. Keep provider choices and IDs intact.
private val InteractionOption.displayLabel: String
    get() = when (label) {
        "是" -> if (id == "yes" || id == "value:true") L10n.text(label) else label
        "否" -> if (id == "no" || id == "value:false") L10n.text(label) else label
        "不填写（可选）" -> if (id.startsWith("velune:elicitation:omit:")) L10n.text(label) else label
        "允许" -> if (id == "accept") L10n.text(label) else label
        "允许这一次" -> if (id == "accept" || id == "allow") L10n.text(label) else label
        "拒绝" -> if (id == "decline" || id == "deny") L10n.text(label) else label
        "取消" -> if (id == "cancel") L10n.text(label) else label
        "权限选项" -> if (approvalKind != null) L10n.text(label) else label
        else -> label
    }

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun InteractionCard(
    interaction: RuntimeInteraction,
    draft: QuestionDraft,
    busy: Boolean,
    connected: Boolean,
    access: InteractionReplyAccess?,
    reply: (RuntimeInteractionReply) -> Unit,
) = BoxWithConstraints {
    val enabled = !busy && connected && access?.allowed == true
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh, shape = RoundedCornerShape(16.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = Modifier.fillMaxWidth().heightIn(max = maxHeight * 0.6f).padding(horizontal = 12.dp, vertical = 6.dp),
    ) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            interaction.source?.takeIf { it.subAgent }?.let { source ->
                Text(source.conversationId, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            when (val kind = interaction.kind) {
                is InteractionKind.Approval -> {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Outlined.Shield, contentDescription = null, modifier = Modifier.size(18.dp), tint = Tone.Attention.color())
                        Text(L10n.diagnostic(kind.title), style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(start = 8.dp).semantics { heading() })
                    }
                    if (kind.detail.isNotBlank()) Surface(color = MaterialTheme.colorScheme.surfaceContainerLowest, shape = RoundedCornerShape(8.dp)) {
                        SelectionContainer {
                            Text(
                                when (kind.detail) {
                                    "请决定是否允许工具操作", "请决定是否允许此工具操作", "此请求需要在 Claude Code 中处理，你可以在这里取消。" -> L10n.text(kind.detail)
                                    else -> kind.detail
                                }, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                                modifier = Modifier.fillMaxWidth().padding(10.dp),
                            )
                        }
                    }
                    InteractionReason(access?.reason)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        kind.options.forEach { option ->
                            FilledTonalButton(enabled = enabled, onClick = { reply(RuntimeInteractionReply.Decision(option.id)) }) { Text(option.displayLabel) }
                        }
                        if (kind.options.none { it.approvalKind == ApprovalOptionKind.CANCEL }) {
                            TextButton(enabled = enabled, onClick = { reply(RuntimeInteractionReply.Cancel) }) { Text(L10n.text("取消请求")) }
                        }
                    }
                }
                is InteractionKind.UserInput -> QuestionFields(draft, kind.questions, enabled, enabled, readOnly = false, reason = access?.reason, reply = reply)
                is InteractionKind.AsyncUserInput -> QuestionFields(
                    draft, kind.questions, enabled, enabled,
                    readOnly = access?.answerInParent == true,
                    reason = access?.reason,
                    reply = reply,
                )
            }
        }
    }
}

@Composable
private fun InteractionReason(reason: String?) {
    reason?.let {
        Text(L10n.diagnostic(it), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

internal class QuestionDraft(kind: InteractionKind?) {
    val choices = mutableStateMapOf<String, Set<String>>()
    val text = mutableStateMapOf<String, String>()
    val other = mutableStateMapOf<String, Boolean>()

    init {
        val questions = when (kind) {
            is InteractionKind.UserInput -> kind.questions
            is InteractionKind.AsyncUserInput -> kind.questions
            else -> emptyList()
        }
        for (question in questions) {
            val value = question.defaultText ?: continue
            when {
                question.options.isEmpty() -> text[question.id] = value
                question.options.any { it.id == value } -> choices[question.id] = setOf(value)
                question.allowOther -> {
                    text[question.id] = value
                    other[question.id] = true
                }
            }
        }
    }

    fun values(question: InteractionQuestion): List<String> {
        val options = choices[question.id].orEmpty()
        val useText = question.options.isEmpty() || other[question.id] == true
        return question.options.filter { it.id in options }.map { it.id } +
            listOfNotNull(text[question.id]?.takeIf { useText && it.isNotBlank() })
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun QuestionFields(
    draft: QuestionDraft,
    questions: List<InteractionQuestion>,
    editable: Boolean,
    enabled: Boolean,
    readOnly: Boolean,
    reason: String?,
    reply: (RuntimeInteractionReply) -> Unit,
) {
    val canAnswer = editable && !readOnly
    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.AutoMirrored.Outlined.HelpOutline, contentDescription = null, modifier = Modifier.size(18.dp), tint = Tone.Attention.color())
        Text(L10n.text("需要你的回答"), style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(start = 8.dp).semantics { heading() })
    }
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        questions.forEachIndexed { index, question ->
            if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
            val selected = draft.choices[question.id].orEmpty()
            val hasOther = draft.other[question.id] == true
            if (questions.size > 1) {
                Text(L10n.text("问题 {0} / {1}", index + 1, questions.size), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            Text(question.text, style = MaterialTheme.typography.bodyMedium)
            if (question.options.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                question.options.forEach { option ->
                    val change = {
                        draft.choices[question.id] = when {
                            !question.multiple -> setOf(option.id)
                            option.id in selected -> selected - option.id
                            else -> selected + option.id
                        }
                        if (!question.multiple) draft.other[question.id] = false
                    }
                    FilterChip(selected = option.id in selected, onClick = change, enabled = canAnswer,
                        label = { Text(option.displayLabel) })
                }
                if (question.allowOther && !readOnly) FilterChip(selected = hasOther, enabled = editable, onClick = {
                    draft.other[question.id] = !hasOther
                    if (!question.multiple && !hasOther) draft.choices.remove(question.id)
                }, label = { Text(L10n.text("其他")) })
            }
            if (!readOnly && (question.options.isEmpty() || hasOther)) OutlinedTextField(
                value = draft.text[question.id].orEmpty(), onValueChange = { draft.text[question.id] = it },
                visualTransformation = if (question.secret) PasswordVisualTransformation() else VisualTransformation.None,
                keyboardOptions = if (question.secret) KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password)
                    else KeyboardOptions.Default,
                modifier = Modifier.fillMaxWidth().semantics { contentDescription = question.text },
                enabled = editable, singleLine = !question.multiline,
                maxLines = if (question.multiline) 5 else 1,
            )
        }
    }
    InteractionReason(reason)
    if (!readOnly) Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button(enabled = enabled && questions.isNotEmpty() && questions.all { draft.values(it).isNotEmpty() }, onClick = {
            reply(RuntimeInteractionReply.Answers(questions.map { InteractionAnswer(it.id, draft.values(it)) }))
        }) { Text(L10n.text("提交")) }
        TextButton(enabled = enabled, onClick = { reply(RuntimeInteractionReply.Cancel) }) { Text(L10n.text("取消")) }
    }
}
