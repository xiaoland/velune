package app.velune.android

import app.velune.bindings.application.WorkingDirectoryProject
import app.velune.bindings.application.ProjectLibraryResult

data class NewConversationDestination(
    val peer: String,
    val runtimeId: String,
    val cwd: String?,
    val projectId: String? = null,
    val projectName: String? = null,
    val nativeProject: Boolean = false,
    val oneTimeDirectory: Boolean = false,
) {
    fun target(draftId: String?) = ConversationTarget.New(runtimeId, cwd, draftId, projectId, projectName, nativeProject)
}

data class NewSessionContext(
    val peer: String,
    val target: ConversationTarget.New,
    val devices: List<Pair<DeviceSummary, DeviceListing>>,
    val selectDestination: (NewConversationDestination) -> Boolean,
    val recentAgent: (String, String) -> String? = { _, _ -> null },
    val saveProject: suspend (String, String, String, String, String, List<String>) -> Unit = { _, _, _, _, _, _ -> },
    val browseFolders: suspend (String, String, String?) -> ProjectLibraryResult.Folders = { _, _, _ -> error("browseFolders") },
    val createProject: suspend (String, String, String, String) -> String = { _, _, _, _ -> error("createProject") },
) {
    private val listing get() = devices.firstOrNull { it.first.peerId == peer }?.second
    val destination get() = NewConversationDestination(
        peer, target.runtimeId, target.cwd, target.projectId,
        target.projectName, target.nativeProject,
    )

    val projectTitle get() = listing?.workingDirectoryProjects?.get(target.runtimeId).orEmpty()
        .find { it.project == destination.projectId }?.name
        ?: destination.projectName ?: target.cwd?.let(::lastPathComponent) ?: L10n.text("无项目")

    internal fun projects(): List<ProjectOption> {
        data class Choice(val source: ProjectLabelSource, val project: WorkingDirectoryProject, val sites: List<Site>)
        val choices = devices.filter { (_, listing) -> listing.loaded }.flatMap { (device, listing) ->
            val projectsByAgent = listing.workingDirectoryProjects.mapValues { (_, choices) -> choices.associateBy { it.project } }
            listing.workingDirectoryProjects.values.flatten().distinctBy { it.project }.map { project ->
                val sites = listing.enabledHarnesses.mapNotNull { agent ->
                    val choice = projectsByAgent[agent.id]?.get(project.project) ?: return@mapNotNull null
                    Site(device, agent, choice)
                }
                val agents = sites.map { it.agent.name }.distinct().joinToString(L10n.text("，")).ifEmpty { null }
                Choice(listing.projectLabelSource(device, project.project, project.name, project.directories.firstOrNull(), agents), project, sites)
            }
        }
        return choices.zip(projectLabels(choices.map { it.source })) { choice, label ->
            ProjectOption(choice.source.device, choice.project, choice.sites, label)
        }.sortedWith(compareBy<ProjectOption> { it.project.name }.thenBy { it.label.qualifier }.thenBy { it.device.name })
    }

    internal fun noProjectSites(): List<Site> = devices.filter { it.canStartConversation() }.flatMap { (device, listing) ->
        listing.enabledHarnesses.map { Site(device, it, null) }
    }

    internal fun activeSites(project: ProjectOption): List<Site> =
        project.sites.filter { site -> devices.any { it.first.peerId == site.device.peerId && it.canStartConversation() } }

    internal fun isCurrentProject(project: ProjectOption) =
        project.device.peerId == peer && project.project.project == destination.projectId

    internal fun requiresProjectRepair(): Boolean {
        val id = target.projectId ?: return false
        val deviceListing = listing ?: return false
        if (!deviceListing.loaded || deviceListing.directoryDisconnected || deviceListing.failure != null) return false
        val project = deviceListing.workingDirectoryProjects[target.runtimeId].orEmpty().find { it.project == id }
        return if (target.nativeProject) {
            project == null || !project.canSelectProject || project.directories.isEmpty() && !deviceListing.harnessLabels[target.runtimeId].isCloudWorkspace()
        } else project == null || target.cwd !in project.directories
    }
}

internal data class ProjectOption(
    val device: DeviceSummary,
    val project: WorkingDirectoryProject,
    val sites: List<Site>,
    val label: ProjectLabel,
) {
    val detail get() = label.details(device.name.takeIf { label.showDevice })
}

internal data class Site(val device: DeviceSummary, val agent: HarnessLabel, val project: WorkingDirectoryProject?) {
    fun destination() = NewConversationDestination(
        device.peerId, agent.id,
        project?.takeUnless { it.canSelectProject }?.directories?.firstOrNull(),
        project?.project, project?.name, project?.canSelectProject == true,
    )
}

internal fun HarnessLabel?.isCloudWorkspace() = this?.family == "cohub"
