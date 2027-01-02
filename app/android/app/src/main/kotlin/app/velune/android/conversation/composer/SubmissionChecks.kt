package app.velune.android

import app.velune.bindings.application.ComposerInputOperation
import app.velune.bindings.application.ComposerInputUpdate
import app.velune.bindings.application.ComposerSubmissionRegistration
import app.velune.bindings.application.ComposerSubmissionStatus
import app.velune.bindings.application.composerSubmissionId
import java.util.UUID
import kotlinx.coroutines.CancellationException

internal fun newComposerSubmissionId() = composerSubmissionId(UUID.randomUUID().toString())

// Only unresolved requests belong in the local cache. The host owns draft recovery.
internal class SubmissionChecks(
    private val queryHost: suspend (String, ComposerSubmissionRegistration?) -> ComposerInputUpdate,
) {
    constructor(conversation: ConversationModel) : this({ id, original ->
        conversation.io(NativeOperation.CONVERSATION_WRITE) {
            it.manageComposerInputs(ComposerInputOperation.QuerySubmission(id, original))
        }
    })

    private val pending = linkedMapOf<String, ComposerSubmissionRegistration>()
    private val history = linkedSetOf<String>()
    private val inFlight = mutableSetOf<String>()
    val saved: List<ComposerSubmissionRegistration> get() = pending.values.toList()
    val savedHistory: List<String> get() = history.toList()

    fun restore(registrations: List<ComposerSubmissionRegistration>, edits: List<String>) {
        registrations.forEach(::record)
        history.addAll(edits)
    }

    fun record(registration: ComposerSubmissionRegistration) {
        pending[registration.submissionId] = registration
    }

    fun begin(registration: ComposerSubmissionRegistration) {
        record(registration)
        inFlight.add(registration.submissionId)
    }

    fun beginHistory(id: String) {
        history.add(id)
        inFlight.add(id)
    }

    fun finish(id: String) { inFlight.remove(id) }

    suspend fun refresh(apply: suspend (String) -> Unit) {
        for (id in pending.keys.toList() + savedHistory) {
            // Querying an unstarted ID seals it, so a background refresh must not race dispatch.
            if (id in inFlight) continue
            try {
                apply(id)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                // A receipt read failure must not interrupt input synchronization.
            }
        }
    }

    suspend fun query(id: String): ComposerInputUpdate? {
        val original = pending[id]
        if (original == null && id !in history) return null
        val update = queryHost(id, original)
        when (update.submission?.status) {
            ComposerSubmissionStatus.ACCEPTED, ComposerSubmissionStatus.NOT_SENT,
            ComposerSubmissionStatus.UNKNOWN -> {
                pending.remove(id)
                history.remove(id)
            }
            else -> return null
        }
        return update
    }
}
