package app.velune.android

import app.velune.bindings.application.FailureClass
import app.velune.bindings.BindingException
import app.velune.bindings.VeluneApplication
import app.velune.bindings.VeluneRemoteEndpoint
import app.velune.bindings.VeluneTranscriptCache
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.ConversationWatch
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.ConversationOrganizationChange
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import android.os.SystemClock
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

internal enum class SessionList {
    ACTIVE, ARCHIVED;

    val archived get() = this == ARCHIVED
    fun viewId(primary: String) = if (archived) "$primary-archive" else primary
}

// Fetching another page advances a cursor. It shares the read telemetry label with search,
// but replaying it after an interrupted response would advance twice.
internal enum class BrowserOperation(
    val operation: NativeOperation,
    val replayable: Boolean = false,
    val activityKey: String? = null,
) {
    SEARCH(NativeOperation.CONVERSATION_READ, replayable = true),
    NEXT_PAGE(NativeOperation.CONVERSATION_READ),
    MANAGE(NativeOperation.CONVERSATION_WRITE),
    CONFIGURE(NativeOperation.CONFIGURATION_WRITE),
    DIRECTORY(NativeOperation.CONFIGURATION_READ, replayable = true),
    LIST(NativeOperation.CONFIGURATION_READ, replayable = true, activityKey = "configuration-list"),
}

internal class DeviceRequests(
    private val scope: CoroutineScope,
    private val offline: StateFlow<Boolean>,
    private val visibleEndpoint: Flow<Long?>,
    private val problems: AndroidProblems,
    private val telemetry: () -> ClientTelemetry,
    private val opened: suspend () -> ConnectionScope,
) {
    private enum class Reporting { NORMAL, OBSERVATION, QUIET }

    private class ApplicationConnection {
        val lock = Mutex()
        var connection: Deferred<VeluneApplication>? = null
    }
    class ConnectionScope(val endpoint: VeluneRemoteEndpoint, val generation: Long, private val scope: CoroutineScope) {
        private val applications = ConcurrentHashMap<Pair<String, SessionList>, ApplicationConnection>()

        fun forget(peer: String) {
            SessionList.entries.forEach { applications.remove(peer to it) }
        }

        suspend fun application(
            peer: String,
            list: SessionList,
            view: String,
            cache: VeluneTranscriptCache,
        ): VeluneApplication {
            val peerApplication = applications.computeIfAbsent(peer to list) { ApplicationConnection() }
            val connection = peerApplication.lock.withLock {
                peerApplication.connection?.takeUnless { it.isCancelled } ?:
                    scope.async {
                        logLoad("remote_application_connect_start")
                        endpoint.connectWithTranscriptCache(peer, list.viewId(view), cache)
                            .also { logLoad("remote_application_connect_ready") }
                    }.also { peerApplication.connection = it }
            }
            return connection.await()
        }
    }
    private val view = "android-" + UUID.randomUUID()
    // Keep only delta bases for the life of this view. The endpoint and its
    // connections still shut down when the app goes into the background.
    private val transcripts by lazy { VeluneTranscriptCache() }

    internal fun forget(peer: String) = transcripts.forget(peer)

    suspend fun <T> call(
        peer: String,
        operation: NativeOperation,
        conversationId: String? = null,
        body: (VeluneApplication) -> T,
    ): T = request(peer, operation, conversationId, Reporting.NORMAL, body)

    internal suspend fun <T> read(
        peer: String,
        operation: NativeOperation,
        conversationId: String? = null,
        body: (VeluneApplication) -> T,
    ): T = retryTransientRead { request(peer, operation, conversationId, Reporting.OBSERVATION, body) }

    internal suspend fun <T> browse(
        peer: String,
        list: SessionList,
        action: BrowserOperation,
        body: (VeluneApplication) -> T,
    ): T = if (action.replayable) {
        retryTransientRead {
            request(peer, action.operation, null, Reporting.OBSERVATION, body, list, action.activityKey)
        }.also {
            action.activityKey?.let { key -> problems.resolved(action.operation.wireName, ProblemLocation(peer), key) }
        }
    } else {
        request(peer, action.operation, null, Reporting.NORMAL, body, list)
    }

    internal suspend fun markDisplayedRead(peer: String, reference: ConversationReference, visitStarted: Long) =
        request(peer, NativeOperation.CONVERSATION_WRITE, reference.conversationId, Reporting.QUIET, {
            it.organizeConversations(listOf(reference), ConversationOrganizationChange.NoteDisplayed(
                (SystemClock.elapsedRealtime() - visitStarted).toULong(),
            ))
        })

    internal suspend fun stopConversation(peer: String, runtimeId: String, conversationId: String, target: String) =
        call(peer, NativeOperation.CANCEL, conversationId) { it.cancelObservedTurn(runtimeId, conversationId, target) }

    private suspend fun <T> request(
        peer: String,
        operation: NativeOperation,
        conversationId: String?,
        reporting: Reporting,
        body: (VeluneApplication) -> T,
        list: SessionList = SessionList.ACTIVE,
        activityKey: String? = null,
    ): T {
        try {
            return telemetry().operation(operation) { carrier ->
                val application = opened().application(peer, list, view, transcripts)
                withContext(Dispatchers.IO) { body(application.withTraceContext(carrier)) }
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            val transient = reporting == Reporting.OBSERVATION && (error.isInterruptedRead() || error.isHistoryReadPending())
            if (reporting != Reporting.QUIET && !transient &&
                (operation != NativeOperation.COMPOSER_SAVE || (error as? BindingException.Diagnostic)?.failureClass != FailureClass.STALE)) {
                val location = ProblemLocation(peer, conversationId)
                problems.record(operation.wireName, location, error, activityKey ?: location.activityKey)
            }
            throw error
        }
    }

    private val feeds = ConcurrentHashMap<String, DeviceChangeFeed>()
    private val online by lazy { offline.map { !it }.stateIn(scope, SharingStarted.Eagerly, !offline.value) }

    private fun feed(peer: String) = feeds.computeIfAbsent(peer) {
        DeviceChangeFeed(scope, online, visibleEndpoint) { listToken, revision, watches, data, waitMs ->
            request(peer, NativeOperation.CONFIGURATION_READ, null, Reporting.QUIET, {
                logLoad("device_change_wait")
                it.awaitChangesWithData(listToken, revision, watches, data, waitMs)
            })
        }
    }

    fun listChanges(peer: String) = feed(peer).observe(DeviceSubscription.Browser)

    fun conversationChanges(peer: String, watch: StateFlow<ConversationWatch?>) =
        feed(peer).observe(DeviceSubscription.Conversation(watch))

    internal fun dataChanges(peer: String, topic: DataTopic) = dataChanges(peer, setOf(topic))

    internal fun dataChanges(peer: String, topics: Set<DataTopic>) =
        feed(peer).observe(DeviceSubscription.Data(topics))
            .map { it.topics.filterKeys(topics::contains) }
            .distinctUntilChanged()
            .filter { it.isNotEmpty() }
}
