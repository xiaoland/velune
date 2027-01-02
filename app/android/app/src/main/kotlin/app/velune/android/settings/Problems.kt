package app.velune.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.os.PersistableBundle
import android.widget.Toast
import app.velune.bindings.application.RecoveryAction
import app.velune.bindings.telemetry.ProblemRecord
import java.time.Instant

data class ProblemLocation(val peer: String, val conversationId: String? = null)

internal sealed class ProblemRecoveryButton(val label: String) {
    data object ReloadList : ProblemRecoveryButton("重新读取会话列表")
    data object Refresh : ProblemRecoveryButton("刷新")
    data class Conversation(val id: String) : ProblemRecoveryButton("查看会话")
    data class Settings(val id: String, val redetect: Boolean) :
        ProblemRecoveryButton(if (redetect) "打开设置并重新检测" else "打开设置")
}

internal fun problemRecoveryButtons(
    recovery: List<RecoveryAction>, activityKey: String?, canUsePeer: Boolean,
    settings: Map<String, Boolean> = emptyMap(),
): List<ProblemRecoveryButton> {
    if (!canUsePeer) return emptyList()
    val listRead = activityKey?.let {
        it.startsWith("history:") || it.startsWith("executable:") || it == "configuration-list" || it.startsWith("configuration-list:")
    } == true
    val conversations = mutableSetOf<String>()
    var refresh = false
    return buildList {
        for (action in recovery) {
            when (action) {
                RecoveryAction.Retry -> if (listRead) refresh = true
                RecoveryAction.Refresh, RecoveryAction.Reconnect -> refresh = true
                is RecoveryAction.ViewConversation -> if (conversations.add(action.conversationId)) {
                    add(ProblemRecoveryButton.Conversation(action.conversationId))
                }
                is RecoveryAction.StopWork -> if (conversations.add(action.conversationId)) {
                    add(ProblemRecoveryButton.Conversation(action.conversationId))
                }
                is RecoveryAction.OpenSettings -> settings[action.target]?.let {
                    add(ProblemRecoveryButton.Settings(action.target, it))
                }
                RecoveryAction.CopyDiagnostics, is RecoveryAction.SignIn -> Unit
            }
        }
        if (refresh) add(if (listRead) ProblemRecoveryButton.ReloadList else ProblemRecoveryButton.Refresh)
    }
}

private const val REQUEST_ID_PREFIX = "\n请求 ID "

internal fun ProblemRecord.displayDetail(): String {
    val message = L10n.diagnostic(failure.message.substringBefore(REQUEST_ID_PREFIX))
    val request = failure.message.substringAfter(REQUEST_ID_PREFIX, "")
    return if (request.isEmpty()) message else L10n.text("{0}\n请求 ID {1}", message, request)
}

internal fun problemReport(location: ProblemLocation?, problem: ProblemRecord?, client: String): String = buildString {
    appendLine(L10n.text("Velune 移动端诊断"))
    appendLine(client)
    val timestamp = problem?.lastOccurredAtUnixMs ?: System.currentTimeMillis()
    appendLine(L10n.text("时间 {value}", Instant.ofEpochMilli(timestamp)))
    (problem?.activity?.peerId ?: location?.peer)?.let { appendLine(L10n.text("执行端 ID {value}", it)) }
    (problem?.activity?.conversationId ?: location?.conversationId)?.let { appendLine(L10n.text("Velune 会话 ID {value}", it)) }
    if (problem != null) {
        appendLine(L10n.text("操作 {value}", problem.headline()))
        appendLine(L10n.text("来源 {value}", problem.activity.subject))
        appendLine(L10n.text("问题 ID {value}", problem.id))
        appendLine(L10n.text("类别 {value}", problem.failure.failureClass.name))
        problem.failure.code.takeIf(String::isNotBlank)?.let { appendLine(L10n.text("代码 {value}", it)) }
        problem.failure.phase.takeIf(String::isNotBlank)?.let { appendLine(L10n.text("阶段 {value}", it)) }
        problem.operationId?.takeIf(String::isNotBlank)?.let { appendLine(L10n.text("操作 ID {value}", it)) }
    }
}.trimEnd()

internal fun ProblemRecord.headline(): String = L10n.text(
    userFacing.title.takeUnless { it.template == "操作" } ?: activity.operation,
)

internal fun ProblemRecord.context(): String? = activity.subject.takeUnless { it == headline() }

internal fun copyDiagnosticText(context: Context, label: String, text: String) {
    val clip = ClipData.newPlainText(label, text)
    clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
    Toast.makeText(context, L10n.text("已复制"), Toast.LENGTH_SHORT).show()
}

internal fun androidDiagnosticClient(): String =
    L10n.text("Velune {0} ({1})\nAndroid {2}\n机型 {3}", BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE, Build.VERSION.RELEASE, Build.MODEL)
