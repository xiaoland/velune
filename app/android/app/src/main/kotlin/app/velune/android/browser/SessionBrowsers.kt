package app.velune.android

import androidx.collection.LruCache
import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationSearch
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

internal data class SessionSearchKey(val peer: String, val query: String, val intent: ConversationBrowserPreferences)

internal class SessionBrowsers(private val hub: DeviceHub, private val scope: CoroutineScope) {
    val active = Browser(SessionList.ACTIVE)
    val archive = Browser(SessionList.ARCHIVED)

    init {
        scope.launch {
            hub.state.filterNotNull().map { state ->
                state.conversationContacts().mapTo(mutableSetOf()) { it.peerId }
            }.distinctUntilChanged().collect { peers ->
                active.retainDevices(peers)
                archive.retainDevices(peers)
            }
        }
    }

    inner class Browser(val list: SessionList) {
        val searches = LruCache<SessionSearchKey, ConversationSearch>(8)
        private val workspaces = mutableMapOf<String, DeviceWorkspace>()

        fun workspace(peer: String) = workspaces.getOrPut(peer) { DeviceWorkspace(hub, peer, scope, list) }

        fun retainDevices(peers: Set<String>) {
            if (workspaces.keys.retainAll(peers)) searches.evictAll()
        }

        suspend fun manage(row: SessionRow, action: SessionManagementAction, title: String?) {
            val owner = workspace(row.peer)
            val other = if (list.archived) active else archive
            scope.async {
                owner.manage(row, action, title)
                searches.evictAll()
                other.searches.evictAll()
                other.workspaces[row.peer]?.invalidateList()
            }.await()
        }
    }
}
