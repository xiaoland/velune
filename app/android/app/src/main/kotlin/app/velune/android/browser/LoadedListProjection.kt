package app.velune.android

import app.velune.bindings.application.ConversationBrowserPreferences
import app.velune.bindings.application.ConversationBrowserProject
import app.velune.bindings.application.ConversationGroup
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.application.LoadedConversationFacts
import app.velune.bindings.application.LoadedConversationSearch
import app.velune.bindings.application.LoadedConversationWindow

internal class LoadedSessionInput(
    private val rows: List<ListedConversation>,
    private val window: LoadedConversationWindow,
) {
    fun project(
        listing: DeviceListing,
        preferences: ConversationBrowserPreferences,
        archived: Boolean,
        search: LoadedConversationSearch,
        pages: List<ConversationGroup>,
        deviceInScope: Boolean,
    ): DeviceListing {
        val sections = window.project(pages, preferences, archived, search, deviceInScope)
        return listing.copy(
            conversations = sections.flatMap { section ->
                section.indices.map { index -> rows[index.toInt()].copy(group = section.group.key) }
            },
            groups = sections.map { it.group },
            browserPreferences = preferences,
        )
    }
}

internal fun DeviceListing.loadedListInput(source: List<ListedConversation>): LoadedSessionInput {
    val rows = source.distinctBy { it.conversation.id }
    val sourceGroups = mutableMapOf<String, LinkedHashSet<ConversationGroupKey>>()
    source.forEach { row ->
        row.group?.let { group -> sourceGroups.getOrPut(row.conversation.id) { LinkedHashSet() } += group }
    }
    val runtimeNames = runtimes.associate { it.id to it.name }
    val projectLabels = mutableMapOf<String, String>()
    val facts = rows.map { row ->
        val summary = row.conversation
        LoadedConversationFacts(
            id = summary.id, runtimeId = summary.runtimeId, title = summary.title.displayText(),
            createdAtUnixMs = summary.createdAtUnixMs,
            project = row.project, initiator = summary.initiator, pinned = row.pinned, archived = row.archived,
            child = summary.parentConversationId != null,
            activity = active[summary.id], failed = row.failed, unread = row.unread,
            positions = row.positions,
            sourceGroups = sourceGroups[summary.id]?.toList().orEmpty(),
            searchContext = listOfNotNull(
                row.project?.let { projectLabels.getOrPut(it) { projectName(it) } },
                summary.cwd,
                runtimeNames[summary.runtimeId] ?: harnessLabels[summary.runtimeId]?.name,
            ),
        )
    }
    return LoadedSessionInput(rows, LoadedConversationWindow(facts))
}

