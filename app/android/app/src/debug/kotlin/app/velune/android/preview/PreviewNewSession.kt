package app.velune.android.preview

import androidx.compose.runtime.mutableStateMapOf
import app.velune.bindings.application.WorkingDirectoryProject
import app.velune.android.ConversationTarget
import app.velune.android.NewSessionContext
import app.velune.android.NewConversationDestination
import app.velune.bindings.application.ProjectLibraryResult
import app.velune.android.canStartConversation

internal fun newPreviewSession(preferredPeer: String?): PreviewConversation {
    val available = PreviewFixtures.listings.filter { it.canStartConversation() }
    val (device, listing) = available.firstOrNull { it.first.peerId == preferredPeer } ?: available.first()
    val harness = listing.enabledHarnesses.first().id
    return PreviewConversation(
        device.peerId,
        PreviewFixtures.newConversation(),
        ConversationTarget.New(harness, listing.workingDirectoryProjects[harness]?.firstOrNull()?.directories?.firstOrNull()),
    )
}

internal class PreviewProjectChoices {
    private val saved = mutableStateMapOf<Pair<String, String>, List<WorkingDirectoryProject>>()

    fun context(peer: String, target: ConversationTarget.New, select: (NewConversationDestination) -> Boolean) =
        NewSessionContext(peer, target, PreviewFixtures.listings.map { (device, listing) ->
            val projects = listing.workingDirectoryProjects.toMutableMap()
            for (agent in listing.harnesses) {
                projects[agent.id] = projects[agent.id].orEmpty() + saved[device.peerId to agent.id].orEmpty()
            }
            device to listing.copy(
                harnesses = listing.harnesses.map { it.copy(environmentId = "preview") },
                workingDirectoryProjects = projects,
            )
        }, select, browseFolders = { _, _, path -> folders(path) }, createProject = { device, agent, path, name ->
            val key = device to agent
            val id = "preview-" + saved[key].orEmpty().size
            saved[key] = saved[key].orEmpty() + WorkingDirectoryProject(id, name, false, listOf(path))
            id
        })

    private fun folders(path: String?): ProjectLibraryResult.Folders {
        val folder = path ?: "/home/demo"
        val children = when (folder) {
            "/" -> listOf("/home")
            "/home" -> listOf("/home/demo")
            "/home/demo" -> listOf("/home/demo/Development", "/home/demo/Documents")
            "/home/demo/Development" -> listOf("/home/demo/Development/artideck", "/home/demo/Development/sample")
            else -> emptyList()
        }
        return ProjectLibraryResult.Folders(folder, if (folder == "/") null else folder.substringBeforeLast('/').ifEmpty { "/" }, children)
    }
}
