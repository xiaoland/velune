package app.velune.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.os.PersistableBundle
import android.widget.Toast
import app.velune.bindings.application.FailureClass
import app.velune.bindings.BindingException
import app.velune.bindings.VeluneTelemetry
import app.velune.bindings.telemetry.DiagnosticProblem
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.time.Instant
import java.util.UUID
import app.velune.bindings.executableHealthFailure
import app.velune.bindings.classifyFailure
import app.velune.bindings.failureUserFacing
import app.velune.bindings.application.ConfigurationSnapshot
import app.velune.bindings.application.Failure
import app.velune.bindings.application.HarnessExecutableHealth
import app.velune.bindings.application.RecoveryAction
import app.velune.bindings.application.UserFacing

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
        it.startsWith("history:") || it.startsWith("executable:") || it == "configuration-list"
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

internal val ProblemLocation.activityKey: String?
    get() = conversationId?.let { "conversation:$it" }

internal val DiagnosticProblem.conversationId: String?
    get() = activityKey?.takeIf { it.startsWith("conversation:") }?.removePrefix("conversation:")

class AndroidProblems(private val scope: CoroutineScope) {
    @Volatile private var binding: VeluneTelemetry? = null
    private val changes = MutableStateFlow(0)
    val revision = changes.asStateFlow()
    private val _storageFailure = MutableStateFlow(false)
    val storageFailure = _storageFailure.asStateFlow()
    private val journal = Mutex()
    private var active: MutableMap<ProblemSignature, String>? = null

    internal fun attach(owner: VeluneTelemetry) {
        binding = owner
        changes.update { it + 1 }
    }

    fun record(source: String, location: ProblemLocation?, error: Exception, activityKey: String? = location?.activityKey) =
        record(diagnosticProblem(source, location, error, activityKey))

    fun record(source: String, location: ProblemLocation, failure: Failure) =
        record(failureProblem(source, location.peer, location.conversationId?.let { "conversation:$it" },
            failure, failureUserFacing(failure), System.currentTimeMillis()))

    private fun record(problem: DiagnosticProblem) {
        scope.launch {
            journal.withLock {
                val owner = binding ?: return@withLock
                try {
                    val ongoing = activeRecords(owner)
                    val key = problem.signature()
                    if (key in ongoing) return@withLock
                    owner.recordProblem(SCOPE, problem)
                    ongoing[key] = problem.id
                    _storageFailure.value = false
                    changes.update { it + 1 }
                } catch (_: BindingException) {
                    _storageFailure.value = true
                }
            }
        }
    }

    internal fun reconcileList(peer: String, snapshot: ConfigurationSnapshot) {
        val now = System.currentTimeMillis()
        val records = mutableListOf<DiagnosticProblem>()
        fun record(key: String, source: String, failure: Failure, copy: UserFacing = failureUserFacing(failure)) {
            records.add(failureProblem(source, peer, key, failure, copy, now))
        }
        fun runtimeName(id: String) = snapshot.runtimeInstances.firstOrNull { it.id == id }?.name ?: id
        for (issue in snapshot.historyFailures) {
            val key = "history:${issue.stage.name}:${issue.runtimeId.length}:${issue.runtimeId}:${issue.conversationId.orEmpty()}"
            val source = listOfNotNull(runtimeName(issue.runtimeId), issue.conversationId).joinToString(L10n.text("，"))
            record(key, source, issue.failure, issue.userFacing ?: failureUserFacing(issue.failure))
        }
        val checkedEntries = mutableSetOf<String>()
        for (runtime in snapshot.runtimeInstances) {
            val key = "executable:${runtime.id}"
            val health = snapshot.harnessExecutableHealth?.get(runtime.id)
            if (health == null && runtime.enabled) continue
            checkedEntries.add(key)
            if (runtime.enabled && health != null) {
                executableHealthFailure(health)?.let { record(key, runtime.name, it, (health as? HarnessExecutableHealth.Unavailable)?.userFacing ?: failureUserFacing(it)) }
            }
        }
        scope.launch {
            journal.withLock {
                val owner = binding ?: return@withLock
                try {
                    val ongoing = activeRecords(owner)
                    val current = records.map { it.signature() }.toSet()
                    val recovered = ongoing.filterKeys {
                        val key = it.activityKey
                        it.peer == peer && it !in current && key != null &&
                            (key.startsWith("history:") || key in checkedEntries)
                    }
                    if (recovered.isNotEmpty()) {
                        owner.resolveProblems(SCOPE, recovered.values.toList())
                        ongoing.keys.removeAll(recovered.keys)
                    }
                    val added = records.filterNot { it.signature() in ongoing }
                    for (problem in added) {
                        owner.recordProblem(SCOPE, problem)
                        ongoing[problem.signature()] = problem.id
                    }
                    if (recovered.isNotEmpty() || added.isNotEmpty()) changes.update { it + 1 }
                    _storageFailure.value = false
                } catch (_: BindingException) {
                    _storageFailure.value = true
                }
            }
        }
    }

    suspend fun read(): List<DiagnosticProblem> = withContext(Dispatchers.IO) {
        checkNotNull(binding) { L10n.text("本地诊断尚未就绪") }.problems(SCOPE)
    }

    suspend fun dismiss(problem: DiagnosticProblem) = withContext(Dispatchers.IO) {
        journal.withLock {
            checkNotNull(binding).dismissProblems(SCOPE, listOf(problem.id))
            val signature = problem.signature()
            active?.let { ongoing ->
                if (ongoing[signature].equals(problem.id, ignoreCase = true)) ongoing.remove(signature)
            }
            changes.update { it + 1 }
        }
    }

    internal fun resolved(source: String, location: ProblemLocation, activityKey: String? = location.activityKey) {
        scope.launch {
            journal.withLock {
                val owner = binding ?: return@withLock
                try {
                    val ongoing = activeRecords(owner)
                    val records = ongoing.filterKeys { it.source == source && it.peer == location.peer && it.activityKey == activityKey }
                    if (records.isEmpty()) return@withLock
                    owner.resolveProblems(SCOPE, records.values.toList())
                    ongoing.keys.removeAll(records.keys)
                    changes.update { it + 1 }
                } catch (_: BindingException) {
                    _storageFailure.value = true
                }
            }
        }
    }

    private fun activeRecords(owner: VeluneTelemetry): MutableMap<ProblemSignature, String> =
        active ?: owner.problems(SCOPE).filter { it.resolvedAtUnixMs == null }.associateTo(mutableMapOf()) {
            it.signature() to it.id
        }.also { active = it }

    private companion object {
        const val SCOPE = "android"
    }
}

private data class ProblemSignature(
    val source: String, val peer: String?, val conversationId: String?, val activityKey: String?, val failureClass: FailureClass,
    val code: String?, val phase: String?, val detail: String,
)

// The request suffix is part of existing journal records. Translate it only when displayed.
private const val REQUEST_ID_PREFIX = "\n请求 ID "

internal fun DiagnosticProblem.displayDetail(): String {
    val message = L10n.diagnostic(detail.substringBefore(REQUEST_ID_PREFIX))
    val request = detail.substringAfter(REQUEST_ID_PREFIX, "")
    return if (request.isEmpty()) message else L10n.text("{0}\n请求 ID {1}", message, request)
}

private fun DiagnosticProblem.signature() = ProblemSignature(
    source, peerId, conversationId, activityKey, failureClass, code, phase, detail.substringBefore(REQUEST_ID_PREFIX),
)

internal fun diagnosticProblem(
    source: String, location: ProblemLocation?, error: Exception, activityKey: String? = location?.activityKey,
): DiagnosticProblem {
    val diagnostic = error as? BindingException.Diagnostic
    val detail = buildString {
        append(error.rawDescription().take(12_000))
        diagnostic?.requestId?.let { append(REQUEST_ID_PREFIX).append("${it.incarnation}/${it.client}/${it.sequence}") }
    }
    val copy = diagnostic?.userFacing
    return DiagnosticProblem(
        id = UUID.randomUUID().toString(), occurredAtUnixMs = System.currentTimeMillis(),
        source = source, detail = detail,
        code = diagnostic?.code, phase = diagnostic?.phase,
        operationId = diagnostic?.operationId,
        peerId = location?.peer, activityKey = activityKey, resolvedAtUnixMs = null,
        failureClass = diagnostic?.failureClass ?: FailureClass.DEFECT,
        title = copy?.title, explanation = copy?.explanation, recovery = copy?.recovery,
    )
}

private fun failureProblem(source: String, peer: String, key: String?, failure: Failure, copy: UserFacing, now: Long) =
    DiagnosticProblem(
        id = UUID.randomUUID().toString(), occurredAtUnixMs = now, source = source,
        detail = failure.message, code = failure.code, phase = failure.phase,
        operationId = null, peerId = peer, activityKey = key, resolvedAtUnixMs = null,
        failureClass = classifyFailure(failure), title = copy.title, explanation = copy.explanation, recovery = copy.recovery,
    )

internal fun problemReport(location: ProblemLocation?, problem: DiagnosticProblem?, client: String): String = buildString {
    appendLine(L10n.text("Velune 移动端诊断"))
    appendLine(client)
    val timestamp = problem?.occurredAtUnixMs ?: System.currentTimeMillis()
    appendLine(L10n.text("时间 {value}", Instant.ofEpochMilli(timestamp)))
    (problem?.peerId ?: location?.peer)?.let { appendLine(L10n.text("执行端 ID {value}", it)) }
    (problem?.conversationId ?: location?.conversationId)?.let { appendLine(L10n.text("Velune 会话 ID {value}", it)) }
    if (problem != null) {
        appendLine(L10n.text("操作 {value}", problem.headline()))
        appendLine(L10n.text("来源 {value}", problem.source))
        appendLine(L10n.text("问题 ID {value}", problem.id))
        appendLine(L10n.text("类别 {value}", problem.failureClass.name))
        problem.code?.takeIf(String::isNotBlank)?.let { appendLine(L10n.text("代码 {value}", it)) }
        problem.phase?.takeIf(String::isNotBlank)?.let { appendLine(L10n.text("阶段 {value}", it)) }
        problem.operationId?.takeIf(String::isNotBlank)?.let { appendLine(L10n.text("操作 ID {value}", it)) }
    }
}.trimEnd()

// The core names the operation. Its generic fallback and bare operation names yield to the caller's label.
internal fun DiagnosticProblem.headline(): String =
    title?.takeIf { it.template != "操作" }?.let { L10n.text(it) }
        ?: if (source.isOperationName()) L10n.text("操作失败") else L10n.text(source)

// The caller's label when it adds something the headline lacks, e.g. which agent or conversation.
internal fun DiagnosticProblem.context(): String? =
    L10n.text(source).takeUnless { source.isOperationName() || it in headline() }

private fun String.isOperationName() =
    firstOrNull()?.isLowerCase() == true && all { it.code < 128 && (it.isLetterOrDigit() || it in "._-") }

internal fun copyDiagnosticText(context: Context, label: String, text: String) {
    val clip = ClipData.newPlainText(label, text)
    clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
    Toast.makeText(context, L10n.text("已复制"), Toast.LENGTH_SHORT).show()
}

internal fun androidDiagnosticClient(): String =
    L10n.text("Velune {0} ({1})\nAndroid {2}\n机型 {3}", BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE, Build.VERSION.RELEASE, Build.MODEL)
