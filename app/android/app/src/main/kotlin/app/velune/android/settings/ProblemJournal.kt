package app.velune.android

import app.velune.bindings.BindingException
import app.velune.bindings.VeluneTelemetry
import app.velune.bindings.application.ConfigurationSnapshot
import app.velune.bindings.application.Failure
import app.velune.bindings.application.FailureClass
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.UserFacing
import app.velune.bindings.telemetry.ProblemActivity
import app.velune.bindings.telemetry.ProblemEvent
import app.velune.bindings.telemetry.ProblemRecord
import app.velune.bindings.telemetry.ProblemSnapshot
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The token belongs to the operation that started, including repeated completion callbacks. */
internal data class ProblemAttempt(val activity: ProblemActivity, val attempt: ULong) {
    fun withConversation(id: String?): ProblemAttempt = if (id == null || activity.conversationId == id) this else
        copy(activity = activity.copy(conversationId = id, subject = "${activity.subject} / $id"))

    fun failed(error: Exception, time: Long): ProblemEvent.Failed {
        val diagnostic = error as? BindingException.Diagnostic
        val detail = buildString {
            append(error.rawDescription().ifBlank { error.javaClass.simpleName }.take(12_000))
            diagnostic?.requestId?.let { append("\n请求 ID ").append("${it.incarnation}/${it.client}/${it.sequence}") }
        }
        val failure = Failure(
            detail, diagnostic?.code?.takeIf(String::isNotBlank) ?: "application_failed",
            diagnostic?.phase?.takeIf(String::isNotBlank) ?: "android",
            null, diagnostic?.failureClass ?: FailureClass.DEFECT,
        )
        return failed(failure, time, diagnostic?.operationId?.takeIf(String::isNotBlank), diagnostic?.userFacing)
    }

    fun failed(failure: Failure, time: Long, operationId: String? = null, copy: UserFacing? = null) =
        ProblemEvent.Failed(activity, attempt, failure, time, operationId, copy)

    fun recovered(time: Long) = ProblemEvent.Recovered(activity.id, attempt, time)
}

internal interface ProblemJournal {
    fun begin(): ULong
    fun read(): ProblemSnapshot
    fun apply(event: ProblemEvent): ProblemSnapshot
    fun reconcile(peer: String, device: String, attempt: ULong, snapshot: ConfigurationSnapshot, time: Long): ProblemSnapshot
}

private class NativeProblemJournal(private val binding: VeluneTelemetry) : ProblemJournal {
    override fun begin() = binding.beginProblemAttempt("android")
    override fun read() = binding.problemRecords("android")
    override fun apply(event: ProblemEvent) = binding.applyProblemEvent("android", event)
    override fun reconcile(peer: String, device: String, attempt: ULong, snapshot: ConfigurationSnapshot, time: Long) =
        binding.reconcileConfigurationProblems("android", peer, device, attempt, snapshot, time)
}

class AndroidProblems(private val scope: CoroutineScope, private val deviceName: (String) -> String = { it }) {
    @Volatile private var journal: ProblemJournal? = null
    private val _snapshot = MutableStateFlow<ProblemSnapshot?>(null)
    val snapshot = _snapshot.asStateFlow()
    private val _storageFailure = MutableStateFlow(false)
    val storageFailure = _storageFailure.asStateFlow()

    internal fun attach(owner: VeluneTelemetry) = attach(NativeProblemJournal(owner))

    internal fun attach(owner: ProblemJournal) {
        journal = owner
        scope.launch { refresh() }
    }

    // Identity is a business key supplied at the start of the work. Unrelated
    // operations use their durably allocated attempt as an independent activity.
    internal suspend fun begin(source: String, label: String, location: ProblemLocation? = null, key: String? = null): ProblemAttempt? =
        withContext(Dispatchers.IO) {
            val attempt = journal?.let { owner ->
                try { owner.begin() } catch (_: BindingException) { _storageFailure.value = true; null }
            } ?: return@withContext null
            activityFor(attempt, source, label, location, key)
        }

    internal suspend fun retry(prior: ProblemAttempt?): ProblemAttempt? = withContext(Dispatchers.IO) {
        val owner = journal ?: return@withContext null
        prior?.let {
            try { it.copy(attempt = owner.begin()) }
            catch (_: BindingException) { _storageFailure.value = true; null }
        }
    }

    internal fun activityFor(attempt: ULong, source: String, label: String, location: ProblemLocation?, key: String?): ProblemAttempt {
        val peer = location?.peer
        val conversation = location?.conversationId
        val subject = listOfNotNull(peer?.let(deviceName), conversation).joinToString(" / ").ifEmpty { "Android" }
        val identity = listOf(source, peer.orEmpty(), conversation.orEmpty(), key ?: "attempt:$attempt")
            .joinToString(":") { "${it.length}:$it" }
        val id = if (key == "configuration-list") "configuration-list:$identity" else identity
        return ProblemAttempt(ProblemActivity(id, LocalizedText(label, emptyList()), subject, conversation, peer), attempt)
    }

    internal suspend fun fail(attempt: ProblemAttempt?, error: Exception) {
        attempt?.let { submit(it.failed(error, System.currentTimeMillis())) }
    }

    internal suspend fun fail(attempt: ProblemAttempt?, failure: Failure, copy: UserFacing? = null) {
        attempt?.let { submit(it.failed(failure, System.currentTimeMillis(), copy = copy)) }
    }

    internal suspend fun recover(attempt: ProblemAttempt?) {
        attempt?.let { submit(it.recovered(System.currentTimeMillis())) }
    }

    internal suspend fun observe(attempt: ProblemAttempt?, id: String, failure: Failure?) {
        attempt?.let { submit(ProblemEvent.Observed(it.activity, it.attempt, id, failure, System.currentTimeMillis())) }
    }

    internal suspend fun reconcileList(attempt: ProblemAttempt?, peer: String, snapshot: ConfigurationSnapshot) {
        attempt?.let { update { owner -> owner.reconcile(peer, deviceName(peer), it.attempt, snapshot, System.currentTimeMillis()) } }
    }

    internal suspend fun submit(event: ProblemEvent) = update { it.apply(event) }

    internal suspend fun refresh(): Boolean = update { it.read() }

    internal suspend fun dismiss(problem: ProblemRecord): Boolean = submit(
        ProblemEvent.Dismissed(problem.id, problem.attempt, System.currentTimeMillis()),
    )

    private suspend fun update(read: (ProblemJournal) -> ProblemSnapshot): Boolean = withContext(Dispatchers.IO) {
        val owner = journal ?: return@withContext false
        try {
            val incoming = read(owner)
            _snapshot.update { installed ->
                if (installed == null || incoming.revision > installed.revision) incoming else installed
            }
            _storageFailure.value = false
            true
        } catch (_: BindingException) {
            _storageFailure.value = true
            false
        }
    }
}
