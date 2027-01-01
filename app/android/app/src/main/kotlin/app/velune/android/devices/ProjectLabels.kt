package app.velune.android

import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationProject

internal data class ProjectLabelSource(
    val device: DeviceSummary,
    val id: String,
    val name: String,
    val directory: String?,
    val agent: String?,
    val worktrees: List<String> = emptyList(),
)

internal data class ProjectLabel(
    val name: String,
    val pathQualifier: String?,
    val identityQualifier: String?,
    val mainDirectory: String?,
    val worktrees: Map<String, String>,
    val showDevice: Boolean,
) {
    val qualifier get() = listOfNotNull(pathQualifier, identityQualifier).joinToString(L10n.text("，")).ifEmpty { null }
    val title: String
        get() {
            val path = pathQualifier?.takeIf { pathParts(it).lastOrNull() == name }
            val title = path ?: name
            val detail = if (path == null) qualifier else identityQualifier
            return detail?.let { L10n.text("{0}（{1}）", title, it) } ?: title
        }

    fun details(device: String? = null): String? = listOfNotNull(
        mainDirectory?.let { L10n.text("主目录：{value}", it) } ?: pathQualifier,
        identityQualifier,
        device,
        worktrees.values.takeIf { it.isNotEmpty() }?.joinToString(L10n.text("，"))
            ?.let { L10n.text("工作树：{value}", it) },
    ).joinToString("\n").ifEmpty { null }
}

private fun pathParts(path: String) = path.split('/', '\\').filter(String::isNotEmpty)

private fun String.isAbsoluteProjectPath() =
    startsWith("/") || startsWith("\\\\") || (getOrNull(1) == ':' && (getOrNull(2) == '/' || getOrNull(2) == '\\'))

private fun pathSuffix(path: String, alternatives: List<String>): String {
    val parts = pathParts(path)
    val others = alternatives.asSequence().filter { it != path }.map(::pathParts).toList()
    for (count in 1..parts.size) {
        val suffix = parts.takeLast(count)
        if (others.none { it.takeLast(count) == suffix }) return suffix.joinToString("/")
    }
    return path
}

internal fun projectLabels(sources: List<ProjectLabelSource>): List<ProjectLabel> {
    val byName = sources.groupBy { it.name }
    return sources.map { source ->
        val namesakes = byName.getValue(source.name)
        val directory = source.directory
        val suffix = directory?.let { pathSuffix(it, namesakes.mapNotNull { item -> item.directory }) }
        val sameDirectory = namesakes.filter { it.device.peerId == source.device.peerId && it.directory == directory }
        val identityQualifier = listOfNotNull(
            source.agent?.takeIf { sameDirectory.size > 1 },
            source.id.takeIf {
                sameDirectory.size > 1 && (source.agent == null || sameDirectory.count { it.agent == source.agent } > 1)
            },
        ).joinToString(L10n.text("，")).ifEmpty { null }
        ProjectLabel(
            source.name, suffix.takeIf { namesakes.size > 1 }, identityQualifier,
            suffix?.takeIf { source.worktrees.isNotEmpty() },
            source.worktrees.associateWith { pathSuffix(it, listOfNotNull(directory) + source.worktrees) },
            namesakes.any { it.device.peerId != source.device.peerId },
        )
    }
}

internal fun DeviceListing.conversationProject(id: String): ConversationProject? =
    conversationProjects[id]

internal fun DeviceListing.projectLabelSource(
    device: DeviceSummary,
    id: String,
    name: String,
    directory: String? = null,
    agent: String? = null,
): ProjectLabelSource {
    val project = conversationProject(id)
    val runtime = project?.nativeRuntimeId
    val primaryFolder = project?.primaryFolder?.takeUnless { it == id && !it.isAbsoluteProjectPath() }
    return ProjectLabelSource(
        device, id, name,
        primaryFolder ?: directory ?: id.takeIf { it.isAbsoluteProjectPath() },
        runtime?.let { runtimeId -> harnessLabels[runtimeId]?.name ?: runtimes.firstOrNull { it.id == runtimeId }?.name } ?: agent,
        project?.worktrees.orEmpty(),
    )
}

internal fun browserProjectLabels(
    listings: List<Pair<DeviceSummary, DeviceListing>>,
): Map<Pair<String, String>, ProjectLabel> {
    val sources = listings.flatMap { (device, listing) ->
        val names = buildMap {
            putAll(listing.projects)
            listing.groups.forEach { group ->
                val path = (group.key as? ConversationGroupKey.Project)?.path
                if (path != null) put(path, group.name ?: get(path) ?: listing.projectName(path))
            }
            listing.conversations.forEach { row ->
                row.project?.let { id -> putIfAbsent(id, listing.projectName(id)) }
            }
        }
        val directoryChoices = listing.workingDirectoryProjects.flatMap { (runtime, choices) ->
            choices.map { choice -> choice.project to (runtime to choice) }
        }.groupBy({ it.first }, { it.second })
        names.map { (id, name) ->
            val choices = directoryChoices[id].orEmpty()
            val directory = choices.firstNotNullOfOrNull { (_, choice) -> choice.directories.firstOrNull() }
            val agents = choices.mapNotNull { (runtime, _) -> listing.harnessLabels[runtime]?.name }.distinct()
                .joinToString(L10n.text("，")).ifEmpty { null }
            listing.projectLabelSource(device, id, name, directory, agents)
        }
    }
    return sources.map { it.device.peerId to it.id }.zip(projectLabels(sources)).toMap()
}
