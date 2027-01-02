package app.velune.android

import app.velune.bindings.application.ChangeNotice
import app.velune.bindings.application.ConversationWatch
import app.velune.bindings.application.DataCursor
import app.velune.bindings.application.DataTopic
import app.velune.bindings.application.ConversationChange
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.supervisorScope
import kotlinx.coroutines.withTimeoutOrNull

internal enum class ChangeFeedMode { CONNECTING, PUSH, DISCONNECTED }

internal data class DeviceChanges(
    val mode: ChangeFeedMode = ChangeFeedMode.CONNECTING,
    val connection: Long = 0,
    val list: ULong? = null,
    val composer: ULong? = null,
    val topics: Map<DataTopic, ULong> = emptyMap(),
    val transcripts: Map<ConversationWatch, ConversationChange> = emptyMap(),
)

internal sealed interface DeviceSubscription {
    data object Browser : DeviceSubscription
    class Conversation(val watch: StateFlow<ConversationWatch?>) : DeviceSubscription
    class Data(val topics: Set<DataTopic>) : DeviceSubscription
}

internal class DeviceChangeFeed(
    scope: CoroutineScope,
    private val online: StateFlow<Boolean>,
    visibleEndpoint: Flow<Long?>,
    private val wait: suspend (ULong?, ULong?, List<ConversationWatch>, List<DataCursor>, UInt) -> ChangeNotice,
) {
    private class Interest(val subscription: DeviceSubscription)

    // An update is relative to the cursor the window supplied. Keep exactly one
    // until that window has applied it or left, even if other windows advance.
    private data class Feed(
        val status: DeviceChanges = DeviceChanges(),
        val subscribers: Map<Interest, Delivery?> = emptyMap(),
    ) {
        fun reset(mode: ChangeFeedMode, epoch: Long) = Feed(
            DeviceChanges(mode = mode, connection = epoch), subscribers.mapValues { null },
        )
    }

    private class Delivery(val watch: ConversationWatch, val update: ConversationChange)

    private val feed = MutableStateFlow(Feed())
    private val visibleInterests = combine(feed, visibleEndpoint) { current, generation ->
        if (generation != null && current.subscribers.isNotEmpty()) current to generation else null
    }.filterNotNull()

    init { scope.launch { follow() } }

    fun observe(subscription: DeviceSubscription): Flow<DeviceChanges> = flow {
        val interest = Interest(subscription)
        feed.update { it.copy(subscribers = it.subscribers + (interest to null)) }
        try {
            var last: DeviceChanges? = null
            feed.collect { current ->
                val delivery = current.subscribers[interest]
                if (delivery == null && last == current.status) return@collect
                last = current.status
                if (delivery == null) {
                    emit(current.status)
                } else {
                    emit(current.status.copy(transcripts = mapOf(delivery.watch to delivery.update)))
                    feed.update {
                        if (it.subscribers[interest] !== delivery) it
                        else it.copy(subscribers = it.subscribers + (interest to null))
                    }
                }
            }
        } finally {
            feed.update { it.copy(subscribers = it.subscribers - interest) }
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    private suspend fun firstVisibleTranscript() = feed
        .map { current ->
            current.subscribers.keys.mapNotNull { (it.subscription as? DeviceSubscription.Conversation)?.watch }
        }
        .distinctUntilChanged()
        .flatMapLatest { it.merge() }
        .filterNotNull()
        .first()

    private suspend fun follow(): Unit = supervisorScope {
        var reconnect = 250L
        var epoch = 0L
        var lastGeneration: Long? = null
        var watchOffset = 0
        var retiring: Job? = null
        while (true) {
            val (current, generation) = visibleInterests.first()
            if (lastGeneration != generation) {
                feed.update { it.reset(ChangeFeedMode.CONNECTING, epoch) }
                lastGeneration = generation
                reconnect = 250L
                continue
            }
            if (!online.value) {
                feed.update { it.reset(ChangeFeedMode.DISCONNECTED, epoch) }
                online.first { it }
                continue
            }
            val previous = current.status
            val wanted = current.subscribers.keys
            val list = (previous.list ?: 0uL).takeIf { wanted.any { it.subscription !is DeviceSubscription.Data } }
            val composer = (previous.composer ?: 0uL).takeIf { wanted.any { it.subscription is DeviceSubscription.Conversation } }
            val targets = wanted.mapNotNull { interest ->
                if (current.subscribers[interest] != null) return@mapNotNull null
                val conversation = interest.subscription as? DeviceSubscription.Conversation
                conversation?.watch?.value?.let { interest to it }
            }
            val uniqueWatches = targets.map { it.second }.distinct()
            if (watchOffset >= uniqueWatches.size) watchOffset = 0
            val watches = (uniqueWatches.drop(watchOffset) + uniqueWatches.take(watchOffset)).take(8)
            if (uniqueWatches.isNotEmpty()) watchOffset = (watchOffset + watches.size) % uniqueWatches.size
            val topics = wanted.flatMap { (it.subscription as? DeviceSubscription.Data)?.topics.orEmpty() }.distinct().map { topic ->
                DataCursor(topic, previous.topics[topic] ?: 0uL)
            }
            if (list == null && composer == null && watches.isEmpty() && topics.isEmpty()) {
                feed.first { it !== current }
                continue
            }
            try {
                // A returning cursor should not sit behind a full idle wait for other windows.
                val processing = current.subscribers.values.any { it != null }
                val notice = if (previous.mode == ChangeFeedMode.PUSH && list != null &&
                    watches.isEmpty() && !processing && retiring?.isCompleted != false) {
                    // 原来的等待不知道新会话的游标。用原游标和新增正文一起重新等待。
                    // 原生调用可能晚于取消返回，每台设备至多允许一个这样的旧请求收尾。
                    val listing = async { wait(list, composer, watches, topics, 2_500u) }
                    val opening = async { firstVisibleTranscript() }
                    try {
                        select<ChangeNotice?> {
                            listing.onAwait { it }
                            opening.onAwait {
                                retiring = listing
                                listing.cancel()
                                null
                            }
                        }
                    } finally {
                        opening.cancel()
                    }
                } else {
                    wait(list, composer, watches, topics, if (processing) 250u else 2_500u)
                } ?: continue
                val deliveries = targets.mapNotNull { (interest, watch) ->
                    val matching = notice.conversations.filter {
                        it.runtimeId == watch.runtimeId && it.conversationId == watch.conversationId && it.since == watch.since
                    }
                    val delivered = matching.firstOrNull { it.observation?.cursor?.let { cursor -> cursor != watch.observationCursor } == true }
                        ?: matching.firstOrNull()
                    delivered?.let { interest to Delivery(watch, it) }
                }.toMap()
                if (previous.mode != ChangeFeedMode.PUSH) epoch++
                val status = DeviceChanges(
                    mode = ChangeFeedMode.PUSH, connection = epoch,
                    list = notice.list.takeIf { list != null },
                    composer = notice.composer.takeIf { composer != null },
                    topics = previous.topics.filterKeys { topic -> topics.any { it.topic == topic } } +
                        notice.topics.associate { it.topic to it.cursor },
                )
                feed.update { active ->
                    Feed(status, active.subscribers.mapValues { (interest, pending) -> deliveries[interest] ?: pending })
                }
                // Let ordinary merges return their cursors together. A window doing a full
                // read can delay this batch by at most one frame, never the following ones.
                if (deliveries.isNotEmpty()) withTimeoutOrNull(16L) {
                    feed.first { next -> deliveries.none { (interest, delivery) -> next.subscribers[interest] === delivery } }
                }
                reconnect = 250L
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                feed.update { it.reset(ChangeFeedMode.DISCONNECTED, epoch) }
                delay(reconnect)
                reconnect = (reconnect * 2).coerceAtMost(4_000L)
            }
        }
    }
}
