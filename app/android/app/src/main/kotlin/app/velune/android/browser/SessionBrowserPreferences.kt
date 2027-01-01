package app.velune.android

import android.content.Context
import androidx.core.content.edit
import app.velune.bindings.application.ConversationBrowserGrouping
import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationBrowserProject
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationGroupSort
import app.velune.bindings.application.ConversationInitiatorFilter
import app.velune.bindings.application.ConversationStatusGroup

internal data class DeviceBrowserChoice(val peer: String, val id: String, val label: String)
internal data class SessionGroupId(val peer: String, val group: ConversationGroupKey)

internal data class SessionBrowserPreferences(
    val device: String? = null,
    val project: DeviceBrowserChoice? = null,
    val withoutProject: Boolean = false,
    val agent: DeviceBrowserChoice? = null,
    val grouping: ConversationBrowserGrouping = ConversationBrowserGrouping.NONE,
    val collapsed: Set<SessionGroupId> = emptySet(),
    val initiator: ConversationInitiatorFilter = ConversationInitiatorFilter.HUMAN,
    val expandedRead: Set<String> = emptySet(),
    val forkFolded: Set<String> = emptySet(),
) {
    val hasFilters: Boolean
        get() = device != null || project != null || withoutProject || agent != null || initiator != ConversationInitiatorFilter.HUMAN

    fun clearFilters() = copy(
        device = null, project = null, withoutProject = false, agent = null, initiator = ConversationInitiatorFilter.HUMAN,
    )

    fun forDevices(peers: Set<String>) = copy(
        device = device?.takeIf { it in peers },
        project = project?.takeIf { it.peer in peers },
        agent = agent?.takeIf { it.peer in peers },
    )

    fun selectDevice(peer: String?) = copy(
        device = peer,
        project = project?.takeIf { peer == null || it.peer == peer },
        agent = agent?.takeIf { peer == null || it.peer == peer },
    )

    fun selectProject(choice: DeviceBrowserChoice? = null, unspecified: Boolean = false) = copy(
        project = choice,
        withoutProject = unspecified,
        agent = agent?.takeIf { choice == null || it.peer == choice.peer },
    )

    fun show(peer: String): Boolean = inProjectScope(peer) && (agent == null || agent.peer == peer)

    fun inProjectScope(peer: String): Boolean =
        (device == null || device == peer) && (project == null || project.peer == peer)

    fun isFolded(group: SessionGroupId): Boolean =
        if (group.group == readGroup) group.peer !in expandedRead else group in collapsed

    fun toggle(group: SessionGroupId) = when {
        group.group == readGroup ->
            copy(expandedRead = if (group.peer in expandedRead) expandedRead - group.peer else expandedRead + group.peer)
        group in collapsed -> copy(collapsed = collapsed - group)
        else -> copy(collapsed = collapsed + group)
    }

    fun toggleFork(row: String) = copy(forkFolded = if (row in forkFolded) forkFolded - row else forkFolded + row)

    fun sameExceptFolds(other: SessionBrowserPreferences) =
        copy(collapsed = other.collapsed, expandedRead = other.expandedRead, forkFolded = other.forkFolded) == other

    fun core(peer: String, archived: Boolean = false) = ConversationBrowserPreferences(
        grouping = if (archived) ConversationBrowserGrouping.NONE else grouping,
        runtimeId = agent?.id?.takeIf { !archived && agent.peer == peer },
        project = when {
            archived -> ConversationBrowserProject.All
            withoutProject -> ConversationBrowserProject.Unspecified
            project?.peer == peer -> ConversationBrowserProject.Path(project.id)
            else -> ConversationBrowserProject.All
        },
        collapsed = if (archived) emptyList() else buildList {
            collapsed.filter { it.peer == peer && it.group != readGroup }.mapTo(this) { it.group }
            if (grouping == ConversationBrowserGrouping.STATUS && peer !in expandedRead) add(readGroup)
        },
        groupSort = ConversationGroupSort.ACTIVITY,
        initiator = if (archived) ConversationInitiatorFilter.ALL else initiator,
        attentionFirst = !archived && grouping != ConversationBrowserGrouping.STATUS,
    )
}

internal class SessionBrowserPreferenceStore(context: Context) {
    private val preferences = context.getSharedPreferences("session-browser", Context.MODE_PRIVATE)

    fun read(): SessionBrowserPreferences = decodeSessionBrowserPreferences(preferences.all)

    fun save(value: SessionBrowserPreferences) {
        preferences.edit {
            encodeSessionBrowserPreferences(value).forEach { (key, text) -> putString(key, text) }
            putStringSet("collapsed", value.collapsed.mapNotNull(::encodeFold).toSet())
            putStringSet("expandedRead", value.expandedRead)
            putStringSet("forkFolded", value.forkFolded)
        }
    }
}

internal fun encodeSessionBrowserPreferences(value: SessionBrowserPreferences): Map<String, String?> = mapOf(
    "device" to value.device,
    "projectPeer" to value.project?.peer,
    "projectId" to value.project?.id,
    "projectLabel" to value.project?.label,
    "withoutProject" to value.withoutProject.toString(),
    "agentPeer" to value.agent?.peer,
    "agentId" to value.agent?.id,
    "agentLabel" to value.agent?.label,
    "grouping" to value.grouping.name,
    "initiator" to value.initiator.name,
)

internal fun decodeSessionBrowserPreferences(values: Map<String, *>): SessionBrowserPreferences {
    fun string(key: String) = values[key] as? String
    fun choice(key: String): DeviceBrowserChoice? {
        val peer = string("${key}Peer") ?: return null
        val id = string("${key}Id") ?: return null
        val label = string("${key}Label") ?: return null
        return DeviceBrowserChoice(peer, id, label)
    }
    val defaults = SessionBrowserPreferences()
    return SessionBrowserPreferences(
        device = string("device"),
        project = choice("project"),
        withoutProject = string("withoutProject").toBoolean(),
        agent = choice("agent"),
        grouping = ConversationBrowserGrouping.entries.firstOrNull { it.name == string("grouping") }
            ?: defaults.grouping,
        collapsed = (values["collapsed"] as? Set<*>)?.filterIsInstance<String>()?.mapNotNull(::decodeFold)
            ?.filterTo(mutableSetOf()) { it.group != readGroup }.orEmpty(),
        initiator = ConversationInitiatorFilter.entries.firstOrNull { it.name == string("initiator") } ?: defaults.initiator,
        expandedRead = (values["expandedRead"] as? Set<*>)?.filterIsInstance<String>()?.toSet().orEmpty(),
        forkFolded = (values["forkFolded"] as? Set<*>)?.filterIsInstance<String>()?.toSet().orEmpty(),
    )
}

internal fun encodeFold(id: SessionGroupId): String? = when (val group = id.group) {
    is ConversationGroupKey.Project -> "${id.peer}|project|${group.path.orEmpty()}"
    is ConversationGroupKey.Runtime -> "${id.peer}|runtime|${group.runtimeId}"
    is ConversationGroupKey.Status -> "${id.peer}|status|${group.status.name}"
    else -> null
}

private fun decodeFold(value: String): SessionGroupId? {
    val parts = value.split('|', limit = 3)
    if (parts.size != 3) return null
    val (peer, type, id) = parts
    val group = when (type) {
        "project" -> ConversationGroupKey.Project(id.ifEmpty { null })
        "runtime" -> ConversationGroupKey.Runtime(id)
        "status" -> ConversationGroupKey.Status(ConversationStatusGroup.entries.firstOrNull { it.name == id } ?: return null)
        else -> return null
    }
    return SessionGroupId(peer, group)
}

internal fun ConversationBrowserPreferences.matches(requested: ConversationBrowserPreferences): Boolean =
    copy(attentionFirst = requested.attentionFirst, initiator = initiator ?: requested.initiator) == requested

private val readGroup = ConversationGroupKey.Status(ConversationStatusGroup.IDLE)

internal fun ConversationBrowserPreferences.matchesIgnoringFolds(requested: ConversationBrowserPreferences): Boolean =
    copy(collapsed = requested.collapsed).matches(requested)
